#![forbid(unsafe_code)]

//! Secret material held separately from `WizardCore`'s emitted Nix model.
//!
//! `SecretString` zeroizes its buffer on drop and masks itself in `Debug`.
//! It deliberately implements neither `Display` nor serde serialization so a
//! password, Wi-Fi PSK or enrollment secret cannot leak through a preview,
//! log line or `format!` call.

use std::collections::BTreeMap;

use zeroize::Zeroizing;

/// A masked, zeroizing UTF-8 secret.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct SecretString {
    inner: Zeroizing<String>,
}

impl SecretString {
    pub fn new(value: impl Into<String>) -> Self {
        Self { inner: Zeroizing::new(value.into()) }
    }

    /// Explicit access for the vault/factotum staging path only.
    pub fn expose_secret(&self) -> &str {
        &self.inner
    }

    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    pub fn len(&self) -> usize {
        self.inner.len()
    }

    /// Constant-time-ish comparison for password confirmation.
    pub fn matches(&self, candidate: &str) -> bool {
        let left = self.inner.as_bytes();
        let right = candidate.as_bytes();
        if left.len() != right.len() {
            return false;
        }
        let mut diff = 0u8;
        for (a, b) in left.iter().zip(right.iter()) {
            diff |= a ^ b;
        }
        diff == 0
    }

    pub fn clear(&mut self) {
        self.inner = Zeroizing::new(String::new());
    }
}

impl std::fmt::Debug for SecretString {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SecretString(<redacted>)")
    }
}

/// All operator secrets in one redacted container, kept out of the Nix spec.
#[derive(Clone, Default)]
pub struct WizardSecrets {
    user_password: Option<SecretString>,
    wifi_passwords: BTreeMap<String, SecretString>,
    join_enrollment_secret: Option<SecretString>,
}

impl WizardSecrets {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn user_password(&self) -> Option<&SecretString> {
        self.user_password.as_ref()
    }

    pub fn set_user_password(&mut self, password: &str) {
        self.user_password = Some(SecretString::new(password));
    }

    pub fn clear_user_password(&mut self) {
        self.user_password = None;
    }

    pub fn set_wifi_password(&mut self, interface: &str, password: &str) {
        self.wifi_passwords.insert(interface.to_owned(), SecretString::new(password));
    }

    pub fn wifi_password(&self, interface: &str) -> Option<&SecretString> {
        self.wifi_passwords.get(interface)
    }

    pub fn clear_wifi_password(&mut self, interface: &str) {
        self.wifi_passwords.remove(interface);
    }

    pub fn set_join_enrollment_secret(&mut self, secret: &str) {
        self.join_enrollment_secret = Some(SecretString::new(secret));
    }

    pub fn join_enrollment_secret(&self) -> Option<&SecretString> {
        self.join_enrollment_secret.as_ref()
    }

    pub fn clear_join_enrollment_secret(&mut self) {
        self.join_enrollment_secret = None;
    }

    /// Drop every secret (factory-reset re-entry never reuses old ones).
    pub fn clear_all(&mut self) {
        self.user_password = None;
        self.wifi_passwords.clear();
        self.join_enrollment_secret = None;
    }

    /// Non-empty secret values for the "nothing leaked into Nix" guard.
    pub fn secret_values(&self) -> Vec<&str> {
        let mut values = Vec::new();
        if let Some(secret) = &self.user_password
            && !secret.is_empty()
        {
            values.push(secret.expose_secret());
        }
        for secret in self.wifi_passwords.values() {
            if !secret.is_empty() {
                values.push(secret.expose_secret());
            }
        }
        if let Some(secret) = &self.join_enrollment_secret
            && !secret.is_empty()
        {
            values.push(secret.expose_secret());
        }
        values
    }
}

impl std::fmt::Debug for WizardSecrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "WizardSecrets(user_password={}, wifi_entries={}, join_secret={})",
            if self.user_password.is_some() { "<set>" } else { "none" },
            self.wifi_passwords.len(),
            if self.join_enrollment_secret.is_some() { "<set>" } else { "none" }
        )
    }
}
