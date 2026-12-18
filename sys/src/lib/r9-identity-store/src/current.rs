use super::*;
use crypto::identity::login::{Login, ParsedLogin};
use crypto::identity::{CredentialError, Gid, ParsedCredential, Principal, Revocations};
use membership::EffectiveGroups;

/// Supply the independently acknowledged checkpoint, not one learned from the input.
/// The callback is for a single in-memory decision. Never do I/O or reenter the source.
pub trait Source {
    fn with_current<T>(
        &self,
        witnessed: Checkpoint,
        now_unix: u64,
        decide: impl FnOnce(Current<'_>) -> T,
    ) -> Result<T>;
}

impl Checkpoint {
    /// A live consumer also remembers its own high watermarks. Drain on pin rotation.
    pub fn check_successor(self, previous: Self) -> Result<()> {
        if self.pins != previous.pins {
            return Err(Error::Pin);
        }
        if let Some(old) = previous.pair {
            self.pair.ok_or(Error::NoPair)?.check(old)?;
        }
        self.crl.check(previous.crl)
    }
}

/// A portable cache of one witnessed publication. The owner must supply the current
/// witness and clock again on every decision, including while disconnected.
pub struct Authorized<'a> {
    pins: &'a [RootPin],
    checkpoint: Checkpoint,
    policy: GroupPolicy<'a>,
    state: CrlState,
}

impl<'a> Authorized<'a> {
    pub fn verify(
        pins: &'a [RootPin],
        limits: PolicyLimits,
        witnessed: Checkpoint,
        pair: Pair<'a>,
        list: Publication<'_>,
        now_unix: u64,
    ) -> Result<Self> {
        let floor = witnessed.pair.ok_or(Error::NoPair)?;
        if PinHistory::of(pins)? != witnessed.pins || !pins.contains(&floor.signer) {
            return Err(Error::Pin);
        }
        let mut state = CrlState::default();
        state.publish(list.witnessed(pins, witnessed.crl)?, now_unix)?;
        let (directory, policy) =
            pair.verify(floor.signer, witnessed.crl.fields.current_epoch, limits, Some(floor))?;
        if pair.floor(&directory, &policy) != floor {
            return Err(Error::Unwitnessed);
        }
        Ok(Self { pins, checkpoint: witnessed, policy, state })
    }

    /// Install an independently witnessed CRL without rebuilding the membership indexes.
    pub fn refresh_crl(
        &mut self,
        witnessed: Checkpoint,
        list: Publication<'_>,
        now_unix: u64,
    ) -> Result<()> {
        witnessed.check_successor(self.checkpoint)?;
        if witnessed.pair != self.checkpoint.pair {
            return Err(Error::Unwitnessed);
        }
        self.state.publish(list.witnessed(self.pins, witnessed.crl)?, now_unix)?;
        self.checkpoint = witnessed;
        Ok(())
    }
}

impl Publication<'_> {
    fn witnessed(self, pins: &[RootPin], expected: CrlFloor) -> Result<VerifiedCrl> {
        if !pins.contains(&expected.signer) {
            return Err(Error::Pin);
        }
        let (list, actual) = self.verify(expected.signer)?;
        if actual != expected {
            return Err(Error::Unwitnessed);
        }
        Ok(list)
    }
}

impl Source for Authorized<'_> {
    fn with_current<T>(
        &self,
        witnessed: Checkpoint,
        now_unix: u64,
        decide: impl FnOnce(Current<'_>) -> T,
    ) -> Result<T> {
        if witnessed != self.checkpoint {
            return Err(Error::Unwitnessed);
        }
        Ok(decide(Current {
            active: *self.pins.last().ok_or(Error::Pin)?,
            policy: &self.policy,
            crl: self.state.fresh(now_unix)?,
            checkpoint: witnessed,
        }))
    }
}

#[cfg(feature = "host")]
impl Source for Store {
    fn with_current<T>(
        &self,
        witnessed: Checkpoint,
        now_unix: u64,
        decide: impl FnOnce(Current<'_>) -> T,
    ) -> Result<T> {
        self.with_snapshot(now_unix, |view| {
            let checkpoint =
                Checkpoint { pins: self.pins, pair: Some(view.floor), crl: view.crl_floor };
            if witnessed != checkpoint {
                return Err(Error::Unwitnessed);
            }
            Ok(decide(Current {
                active: self.active,
                policy: &view.policy,
                crl: view.crl,
                checkpoint,
            }))
        })?
    }
}

/// Cannot be assembled from independently acquired public snapshot fields.
pub struct Current<'a> {
    active: RootPin,
    policy: &'a GroupPolicy<'a>,
    crl: FreshCrl<'a>,
    checkpoint: Checkpoint,
}

impl Current<'_> {
    pub fn checkpoint(&self) -> Checkpoint {
        self.checkpoint
    }

    pub fn credential_root(&self) -> &RootPin {
        &self.active
    }

    pub fn crl(&self) -> &FreshCrl<'_> {
        &self.crl
    }

    pub fn group_id(&self, name: &str) -> Option<Gid> {
        self.policy.group_id(self.active.domain, name)
    }

    /// Bind the snapshot to a distinct authenticated live handoff and recompute local admission.
    pub fn verify_login(
        &self,
        block: &[u8],
        live: &Login,
        peer: &[u8; 32],
        min_valid_epoch: u16,
    ) -> Result<EffectiveGroups<'_>> {
        let parsed = ParsedLogin::decode(block).map_err(Error::Credential)?;
        if parsed.login != *live
            || min_valid_epoch == 0
            || parsed.login.policy_domain != self.active.domain
        {
            return Err(Error::Unwitnessed);
        }
        let groups = self.resolve_local(&parsed.credential, peer, min_valid_epoch)?;
        let (domain, set) = groups.effective();
        if domain != live.policy_domain
            || !set.iter().eq(parsed.effective.iter())
            || matches!(groups.user_name(), "" | "none")
        {
            return Err(Error::Unwitnessed);
        }
        Ok(groups)
    }

    /// Local slot only. The peer key must come from the authenticated exchange.
    pub fn resolve_local(
        &self,
        credential: &ParsedCredential,
        peer: &[u8; 32],
        min_valid_epoch: u16,
    ) -> Result<EffectiveGroups<'_>> {
        let verified = credential
            .verify(&self.active, peer, self.crl.fields().current_epoch, &self.crl)
            .map_err(Error::Credential)?;
        let floor = min_valid_epoch.max(self.checkpoint.pair.ok_or(Error::NoPair)?.min_valid_epoch);
        if verified.leaf().fields.valid_from < floor
            || verified.authority().is_some_and(|ca| ca.fields.valid_from < floor)
        {
            return Err(Error::Credential(CredentialError::BelowEpochFloor));
        }
        let groups = self.policy.resolve(0, &verified).map_err(Error::Policy)?;
        let Principal::User(domain, uid) = groups.mapped() else {
            return Err(Error::Policy(membership::Error::NotUser));
        };
        if self.crl.is_user_revoked(domain, uid) {
            return Err(Error::Credential(CredentialError::RevokedUser(domain, uid)));
        }
        Ok(groups)
    }
}
