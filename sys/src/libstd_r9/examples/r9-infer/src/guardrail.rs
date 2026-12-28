//! Bounded, scoped public-inference admission controls keyed by an
//! authenticated principal-capability bridge from sealed transport.
//!
//! No function accepts an unauthenticated `uname` or display context as
//! identity. Missing or bad bridge capabilities fail closed. Controls cover
//! only remote `/mnt/llm` and exported GPU service scopes and never touch
//! GPUI, meshviz, display release, or presentation state.

use std::collections::BTreeMap;

use crypto::identity::Uid;
use crypto::mac::Blake3;
use r9_rbac::PermMask;

pub const CAPABILITY_BRIDGE_DOMAIN: &[u8] = b"r9 infer principal capability bridge\0";
pub const CAPABILITY_CLAIMS_LEN: usize = 32;
pub const CAPABILITY_WIRE_LEN: usize = 48;
pub const MAX_SESSION_NAME_BYTES: usize = 64;
pub const MAX_MODEL_LABEL_BYTES: usize = 128;

#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum InferenceScope {
    RemoteLlm = 1,
    ExportedGpu = 2,
}

impl InferenceScope {
    fn from_byte(raw: u8) -> Option<Self> {
        match raw {
            1 => Some(Self::RemoteLlm),
            2 => Some(Self::ExportedGpu),
            _ => None,
        }
    }

    const fn as_byte(self) -> u8 {
        self as u8
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum AuthTier {
    Anonymous = 0,
    Federated = 1,
    DomainMember = 2,
    SystemPool = 0xFF,
}

impl AuthTier {
    pub const fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Anonymous),
            1 => Some(Self::Federated),
            2 => Some(Self::DomainMember),
            0xFF => Some(Self::SystemPool),
            _ => None,
        }
    }

    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct PrincipalKey {
    pub provider_slot: u16,
    pub auth_tier: AuthTier,
    pub principal_uid: Option<Uid>,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct SealedPrincipalClaims {
    pub provider_slot: u16,
    pub auth_tier: AuthTier,
    pub principal_uid: Option<Uid>,
    pub mapped_uid: Option<Uid>,
    pub policy_seq: u64,
    pub scope_id: u16,
    pub perm_mask: u16,
    pub scope: InferenceScope,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct PrincipalCapability {
    claims: SealedPrincipalClaims,
    mac: [u8; 16],
}

impl PrincipalCapability {
    pub fn provider_slot(&self) -> u16 {
        self.claims.provider_slot
    }

    pub fn principal_uid(&self) -> Option<Uid> {
        self.claims.principal_uid
    }

    pub fn mapped_uid(&self) -> Option<Uid> {
        self.claims.mapped_uid
    }

    pub fn auth_tier_kind(&self) -> AuthTier {
        self.claims.auth_tier
    }

    pub fn auth_tier(&self) -> u8 {
        self.claims.auth_tier.as_u8()
    }

    pub fn policy_seq(&self) -> u64 {
        self.claims.policy_seq
    }

    pub fn scope_id(&self) -> u16 {
        self.claims.scope_id
    }

    pub fn perm_mask(&self) -> PermMask {
        PermMask(self.claims.perm_mask)
    }

    pub fn scope(&self) -> InferenceScope {
        self.claims.scope
    }

    pub fn key(&self) -> PrincipalKey {
        PrincipalKey {
            provider_slot: self.claims.provider_slot,
            auth_tier: self.claims.auth_tier,
            principal_uid: self.claims.principal_uid,
        }
    }

    pub fn is_anonymous(&self) -> bool {
        self.claims.auth_tier == AuthTier::Anonymous
    }

    pub fn claims(&self) -> SealedPrincipalClaims {
        self.claims
    }

    fn canonical_bytes(&self) -> [u8; CAPABILITY_CLAIMS_LEN] {
        let mut out = [0u8; CAPABILITY_CLAIMS_LEN];
        out[0..2].copy_from_slice(&self.claims.provider_slot.to_le_bytes());
        out[2] = self.claims.auth_tier.as_u8();
        out[3] = self.claims.scope.as_byte();
        out[4..12].copy_from_slice(&self.claims.principal_uid.map_or(0, Uid::get).to_le_bytes());
        out[12..20].copy_from_slice(&self.claims.mapped_uid.map_or(0, Uid::get).to_le_bytes());
        out[20..22].copy_from_slice(&self.claims.scope_id.to_le_bytes());
        out[22..24].copy_from_slice(&self.claims.perm_mask.to_le_bytes());
        out[24..32].copy_from_slice(&self.claims.policy_seq.to_le_bytes());
        out
    }

    fn compute_mac(bridge_key: &[u8; 32], claims: &SealedPrincipalClaims) -> [u8; 16] {
        let mut hasher = Blake3::new_keyed(bridge_key);
        hasher.update(CAPABILITY_BRIDGE_DOMAIN);
        let zero = Self { claims: *claims, mac: [0; 16] };
        hasher.update(&zero.canonical_bytes());
        let digest = hasher.finalize();
        let mut mac = [0u8; 16];
        mac.copy_from_slice(&digest[..16]);
        mac
    }

    fn verify_mac(&self, bridge_key: &[u8; 32]) -> bool {
        let expected = Self::compute_mac(bridge_key, &self.claims);
        let mut diff = 0u8;
        for index in 0..16 {
            diff |= expected[index] ^ self.mac[index];
        }
        diff == 0
    }

    /// The canonical capability wire form: 32-byte claims followed by the
    /// 16-byte keyed-BLAKE3 MAC.
    pub fn to_bytes(&self) -> [u8; CAPABILITY_WIRE_LEN] {
        let mut out = [0u8; CAPABILITY_WIRE_LEN];
        out[..CAPABILITY_CLAIMS_LEN].copy_from_slice(&self.canonical_bytes());
        out[CAPABILITY_CLAIMS_LEN..].copy_from_slice(&self.mac);
        out
    }

    pub fn from_bytes(bytes: &[u8; CAPABILITY_WIRE_LEN]) -> Result<Self, GuardrailError> {
        let auth_tier = AuthTier::from_u8(bytes[2]).ok_or(GuardrailError::InvalidIdentity)?;
        let scope = InferenceScope::from_byte(bytes[3]).ok_or(GuardrailError::ScopeDenied)?;
        let uid = |raw: [u8; 8]| -> Result<Option<Uid>, GuardrailError> {
            let value = u64::from_le_bytes(raw);
            if value == 0 {
                Ok(None)
            } else {
                Uid::new(value).map(Some).map_err(|_| GuardrailError::InvalidIdentity)
            }
        };
        let claims = SealedPrincipalClaims {
            provider_slot: u16::from_le_bytes([bytes[0], bytes[1]]),
            auth_tier,
            principal_uid: uid(bytes[4..12].try_into().expect("8"))?,
            mapped_uid: uid(bytes[12..20].try_into().expect("8"))?,
            scope,
            scope_id: u16::from_le_bytes([bytes[20], bytes[21]]),
            perm_mask: u16::from_le_bytes([bytes[22], bytes[23]]),
            policy_seq: u64::from_le_bytes(bytes[24..32].try_into().expect("8")),
        };
        validate_claims(&claims)?;
        let mut mac = [0u8; 16];
        mac.copy_from_slice(&bytes[CAPABILITY_CLAIMS_LEN..]);
        Ok(Self { claims, mac })
    }
}

/// The sealed transport side that issues authenticated principal capabilities.
pub struct SealedTransportBridge {
    bridge_key: [u8; 32],
}

impl SealedTransportBridge {
    pub const fn new(bridge_key: [u8; 32]) -> Self {
        Self { bridge_key }
    }

    /// Issue a capability from verified sealed-session claims only.
    pub fn issue(
        &self,
        claims: SealedPrincipalClaims,
    ) -> Result<PrincipalCapability, GuardrailError> {
        validate_claims(&claims)?;
        let mac = PrincipalCapability::compute_mac(&self.bridge_key, &claims);
        Ok(PrincipalCapability { claims, mac })
    }

    /// Verify a capability issued by this bridge; missing or forged
    /// capabilities fail closed.
    pub fn verify<'a>(
        &self,
        capability: Option<&'a PrincipalCapability>,
    ) -> Result<&'a PrincipalCapability, GuardrailError> {
        let capability = capability.ok_or(GuardrailError::MissingCapability)?;
        validate_claims(&capability.claims)?;
        if !capability.verify_mac(&self.bridge_key) {
            return Err(GuardrailError::InvalidCapability);
        }
        Ok(capability)
    }

    /// Decode and verify the canonical capability wire form.
    pub fn decode(
        &self,
        bytes: &[u8; CAPABILITY_WIRE_LEN],
    ) -> Result<PrincipalCapability, GuardrailError> {
        let capability = PrincipalCapability::from_bytes(bytes)?;
        if !capability.verify_mac(&self.bridge_key) {
            return Err(GuardrailError::InvalidCapability);
        }
        Ok(capability)
    }
}

fn validate_identity(claims: &SealedPrincipalClaims) -> Result<(), GuardrailError> {
    let has_uids = claims.principal_uid.is_some() && claims.mapped_uid.is_some();
    let no_uids = claims.principal_uid.is_none() && claims.mapped_uid.is_none();
    let valid = match claims.auth_tier {
        AuthTier::Anonymous | AuthTier::SystemPool => claims.provider_slot == 0 && no_uids,
        AuthTier::DomainMember => claims.provider_slot == 0 && has_uids,
        AuthTier::Federated => claims.provider_slot != 0 && has_uids,
    };
    if valid { Ok(()) } else { Err(GuardrailError::InvalidIdentity) }
}

fn validate_claims(claims: &SealedPrincipalClaims) -> Result<(), GuardrailError> {
    validate_identity(claims)?;
    if PermMask(claims.perm_mask).has_reserved_bits() {
        return Err(GuardrailError::InvalidIdentity);
    }
    if InferenceScope::from_byte(claims.scope.as_byte()).is_none() {
        return Err(GuardrailError::ScopeDenied);
    }
    Ok(())
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum GuardrailError {
    MissingCapability,
    InvalidCapability,
    InvalidIdentity,
    ScopeDenied,
    StalePolicySequence,
    UnauthorizedModelControl,
    PermissionDenied,
    SessionLimitExceeded,
    PrincipalLimitExceeded,
    SessionNotFound,
    ForeignSession,
    InvalidSessionName,
    PromptEmpty,
    PromptTooLarge,
    OutputTooLarge,
    TokenBudgetExceeded,
    InvalidTokenRequest,
    ModelNotLoaded,
    InvalidModelLabel,
}

impl std::fmt::Display for GuardrailError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for GuardrailError {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InferenceLimits {
    pub max_sessions_total: usize,
    pub max_sessions_per_principal: usize,
    pub max_principals: usize,
    pub max_prompt_bytes: usize,
    pub max_output_bytes: usize,
    pub max_tokens_per_turn: usize,
    pub max_tokens_total_per_principal: u64,
}

impl Default for InferenceLimits {
    fn default() -> Self {
        Self {
            max_sessions_total: 32,
            max_sessions_per_principal: 4,
            max_principals: 64,
            max_prompt_bytes: 16 * 1024,
            max_output_bytes: 64 * 1024,
            max_tokens_per_turn: 1024,
            max_tokens_total_per_principal: 64 * 1024,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GuardedSession {
    pub name: String,
    pub owner: PrincipalKey,
    pub policy_seq: u64,
    pub scope: InferenceScope,
    pub prompt_bytes: usize,
    pub output_bytes: usize,
    pub tokens_used: u64,
    pub turns: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InferenceTurn {
    pub session: String,
    pub prompt_bytes: usize,
    pub output_bytes: usize,
    pub tokens_reserved: usize,
    pub turns: u64,
    pub policy_seq: u64,
}

#[derive(Clone, Debug)]
struct PrincipalState {
    mapped_uid: Option<Uid>,
    policy_seq: u64,
    tokens_used: u64,
    sessions: BTreeMap<String, GuardedSession>,
}

/// Bounded synthetic inference guardrail state. It exercises admission,
/// ownership, limits, and policy-generation fencing without model downloads
/// or any display/GPUI state.
pub struct GuardedInference {
    bridge_key: [u8; 32],
    limits: InferenceLimits,
    model_label: Option<String>,
    principals: BTreeMap<PrincipalKey, PrincipalState>,
}

impl GuardedInference {
    pub const fn new(bridge_key: [u8; 32], limits: InferenceLimits) -> Self {
        Self { bridge_key, limits, model_label: None, principals: BTreeMap::new() }
    }

    pub fn limits(&self) -> InferenceLimits {
        self.limits
    }

    /// Verify a capability against this service's bridge key and return its
    /// authenticated principal key. Missing/invalid capabilities fail closed.
    pub fn authorize(
        &self,
        cap: Option<&PrincipalCapability>,
    ) -> Result<PrincipalKey, GuardrailError> {
        Ok(self.verify(cap)?.key())
    }

    /// Require an explicit permission bit on a verified capability.
    pub fn require_permission(
        &self,
        cap: Option<&PrincipalCapability>,
        permission: PermMask,
    ) -> Result<PrincipalKey, GuardrailError> {
        let cap = self.verify(cap)?;
        if !cap.perm_mask().contains(permission) {
            return Err(GuardrailError::PermissionDenied);
        }
        Ok(cap.key())
    }

    /// Model load/reset control requires a verified, non-anonymous capability
    /// carrying explicit DELEGATE permission. Checking this before I/O keeps
    /// failed loads from changing service state.
    pub fn require_model_control(
        &self,
        cap: Option<&PrincipalCapability>,
    ) -> Result<PrincipalKey, GuardrailError> {
        let cap = self.verify(cap)?;
        if cap.is_anonymous() || !cap.perm_mask().contains(PermMask::DELEGATE) {
            return Err(GuardrailError::UnauthorizedModelControl);
        }
        Ok(cap.key())
    }

    pub(crate) fn preload_model_label(&mut self, label: &str) {
        self.model_label = Some(label.to_owned());
    }

    pub fn model_label(&self) -> Option<&str> {
        self.model_label.as_deref()
    }

    pub fn total_session_count(&self) -> usize {
        self.principals.values().map(|state| state.sessions.len()).sum()
    }

    pub fn principal_count(&self) -> usize {
        self.principals.len()
    }

    pub fn verify<'a>(
        &self,
        cap: Option<&'a PrincipalCapability>,
    ) -> Result<&'a PrincipalCapability, GuardrailError> {
        let cap = cap.ok_or(GuardrailError::MissingCapability)?;
        validate_claims(&cap.claims)?;
        if !cap.verify_mac(&self.bridge_key) {
            return Err(GuardrailError::InvalidCapability);
        }
        if let Some(state) = self.principals.get(&cap.key())
            && cap.policy_seq() < state.policy_seq
        {
            return Err(GuardrailError::StalePolicySequence);
        }
        Ok(cap)
    }

    fn admit<'a>(
        &mut self,
        cap: &'a PrincipalCapability,
    ) -> Result<&mut PrincipalState, GuardrailError> {
        let key = cap.key();
        if !self.principals.contains_key(&key) {
            if self.principals.len() >= self.limits.max_principals {
                return Err(GuardrailError::PrincipalLimitExceeded);
            }
            self.principals.insert(
                key,
                PrincipalState {
                    mapped_uid: cap.mapped_uid(),
                    policy_seq: cap.policy_seq(),
                    tokens_used: 0,
                    sessions: BTreeMap::new(),
                },
            );
        }
        let state = self.principals.get_mut(&key).ok_or(GuardrailError::InvalidCapability)?;
        if cap.policy_seq() < state.policy_seq {
            return Err(GuardrailError::StalePolicySequence);
        }
        if cap.policy_seq() > state.policy_seq {
            state.policy_seq = cap.policy_seq();
        }
        state.mapped_uid = cap.mapped_uid();
        Ok(state)
    }

    fn validate_session_name(name: &str) -> Result<(), GuardrailError> {
        if name.is_empty()
            || name.len() > MAX_SESSION_NAME_BYTES
            || name.starts_with('.')
            || name.contains('/')
            || name.chars().any(|ch| ch.is_control() || ch.is_whitespace())
        {
            return Err(GuardrailError::InvalidSessionName);
        }
        Ok(())
    }

    /// Loads or replaces a synthetic model label. Requires authenticated
    /// `DELEGATE` capability; anonymous and implicit system-pool identities
    /// are rejected even if a bogus bit were set.
    pub fn load_model(
        &mut self,
        cap: Option<&PrincipalCapability>,
        label: &str,
    ) -> Result<(), GuardrailError> {
        let cap = self.verify(cap)?;
        if cap.is_anonymous() {
            return Err(GuardrailError::UnauthorizedModelControl);
        }
        if !cap.perm_mask().contains(PermMask::DELEGATE) {
            return Err(GuardrailError::UnauthorizedModelControl);
        }
        if label.is_empty()
            || label.len() > MAX_MODEL_LABEL_BYTES
            || label.contains("://")
            || label.contains('\n')
            || label.contains('\r')
        {
            return Err(GuardrailError::InvalidModelLabel);
        }
        let _ = self.admit(cap)?;
        self.model_label = Some(label.to_owned());
        Ok(())
    }

    pub fn reset_model(&mut self, cap: Option<&PrincipalCapability>) -> Result<(), GuardrailError> {
        let cap = self.verify(cap)?;
        if cap.is_anonymous() || !cap.perm_mask().contains(PermMask::DELEGATE) {
            return Err(GuardrailError::UnauthorizedModelControl);
        }
        let _ = self.admit(cap)?;
        self.model_label = None;
        Ok(())
    }

    pub fn create_session(
        &mut self,
        cap: Option<&PrincipalCapability>,
        name: &str,
    ) -> Result<(), GuardrailError> {
        let cap = self.verify(cap)?;
        Self::validate_session_name(name)?;
        if !cap.perm_mask().contains(PermMask::READ) {
            return Err(GuardrailError::PermissionDenied);
        }
        let total_before = self.total_session_count();
        let per_limit = self.limits.max_sessions_per_principal;
        let total_limit = self.limits.max_sessions_total;
        let state = self.admit(cap)?;
        if state.sessions.contains_key(name) {
            return Ok(());
        }
        if total_before >= total_limit {
            return Err(GuardrailError::SessionLimitExceeded);
        }
        if state.sessions.len() >= per_limit {
            return Err(GuardrailError::SessionLimitExceeded);
        }
        let policy_seq = cap.policy_seq();
        let owner = cap.key();
        let scope = cap.scope();
        state.sessions.insert(
            name.to_owned(),
            GuardedSession {
                name: name.to_owned(),
                owner,
                policy_seq,
                scope,
                prompt_bytes: 0,
                output_bytes: 0,
                tokens_used: 0,
                turns: 0,
            },
        );
        Ok(())
    }

    /// Admits one bounded prompt turn. Only the owning principal may use a
    /// session. Scope admission maps `RemoteLlm` and `ExportedGpu` to the
    /// authenticated capability, never to display state.
    pub fn submit_prompt(
        &mut self,
        cap: Option<&PrincipalCapability>,
        name: &str,
        prompt: &[u8],
        requested_tokens: usize,
    ) -> Result<InferenceTurn, GuardrailError> {
        let cap = self.verify(cap)?;
        Self::validate_session_name(name)?;
        if self.model_label.is_none() {
            return Err(GuardrailError::ModelNotLoaded);
        }
        if prompt.is_empty() {
            return Err(GuardrailError::PromptEmpty);
        }
        if prompt.len() > self.limits.max_prompt_bytes {
            return Err(GuardrailError::PromptTooLarge);
        }
        if requested_tokens == 0 || requested_tokens > self.limits.max_tokens_per_turn {
            return Err(GuardrailError::InvalidTokenRequest);
        }
        let need = match cap.scope() {
            InferenceScope::RemoteLlm => PermMask::STREAM,
            InferenceScope::ExportedGpu => PermMask::STREAM.union(PermMask::EXEC),
        };
        if !cap.perm_mask().contains(need) {
            return Err(GuardrailError::PermissionDenied);
        }
        let key = cap.key();
        let max_output = self.limits.max_output_bytes;
        let max_total_tokens = self.limits.max_tokens_total_per_principal;
        let policy_seq = cap.policy_seq();
        let scope = cap.scope();
        let state = self.principals.get_mut(&key).ok_or(GuardrailError::SessionNotFound)?;
        if policy_seq < state.policy_seq {
            return Err(GuardrailError::StalePolicySequence);
        }
        if policy_seq > state.policy_seq {
            state.policy_seq = policy_seq;
        }
        let session = state
            .sessions
            .get_mut(name)
            .ok_or(GuardrailError::SessionNotFound)?;
        if session.owner != key {
            return Err(GuardrailError::ForeignSession);
        }
        if state.tokens_used.saturating_add(requested_tokens as u64) > max_total_tokens {
            return Err(GuardrailError::TokenBudgetExceeded);
        }
        let estimated_output = requested_tokens.saturating_mul(4);
        if estimated_output > max_output {
            return Err(GuardrailError::OutputTooLarge);
        }
        session.prompt_bytes = prompt.len();
        session.output_bytes = estimated_output;
        session.tokens_used = session.tokens_used.saturating_add(requested_tokens as u64);
        session.turns = session.turns.saturating_add(1);
        session.policy_seq = policy_seq;
        session.scope = scope;
        state.tokens_used = state.tokens_used.saturating_add(requested_tokens as u64);
        Ok(InferenceTurn {
            session: name.to_owned(),
            prompt_bytes: prompt.len(),
            output_bytes: estimated_output,
            tokens_reserved: requested_tokens,
            turns: session.turns,
            policy_seq,
        })
    }

    pub fn read_output(
        &self,
        cap: Option<&PrincipalCapability>,
        name: &str,
    ) -> Result<usize, GuardrailError> {
        let cap = self.verify(cap)?;
        let key = cap.key();
        let state = self.principals.get(&key).ok_or(GuardrailError::SessionNotFound)?;
        let session = state.sessions.get(name).ok_or(GuardrailError::SessionNotFound)?;
        if session.owner != key {
            return Err(GuardrailError::ForeignSession);
        }
        if !cap.perm_mask().contains(PermMask::READ) {
            return Err(GuardrailError::PermissionDenied);
        }
        Ok(session.output_bytes)
    }

    /// Lists only the caller's own sessions; a caller can never enumerate
    /// another principal's or anonymous pool's names.
    pub fn list_sessions(
        &self,
        cap: Option<&PrincipalCapability>,
    ) -> Result<Vec<GuardedSession>, GuardrailError> {
        let cap = self.verify(cap)?;
        let key = cap.key();
        let Some(state) = self.principals.get(&key) else {
            return Ok(Vec::new());
        };
        Ok(state.sessions.values().cloned().collect())
    }

    pub fn reset_sessions(
        &mut self,
        cap: Option<&PrincipalCapability>,
    ) -> Result<usize, GuardrailError> {
        let cap = self.verify(cap)?;
        let key = cap.key();
        let Some(state) = self.principals.get_mut(&key) else {
            return Ok(0);
        };
        let cleared = state.sessions.len();
        state.sessions.clear();
        state.tokens_used = 0;
        Ok(cleared)
    }

    pub fn token_usage(&self, cap: Option<&PrincipalCapability>) -> Result<u64, GuardrailError> {
        let cap = self.verify(cap)?;
        Ok(self
            .principals
            .get(&cap.key())
            .map_or(0, |state| state.tokens_used))
    }
}

/// Compatibility alias used by synthetic fixture tests.
pub type InferenceGuardrails = GuardedInference;
