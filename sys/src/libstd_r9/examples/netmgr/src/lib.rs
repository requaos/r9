//! `netmgr`: a standalone r9 network manager.
//!
//! The crate is split into a pure, host-testable engine (`wire`, `model`,
//! `secret`, `canvas`, `icons`, `backend`, `engine`, `layout`, `render`)
//! and a thin live `r9-draw` window in `main.rs`.  All filesystem and
//! factotum access goes through the injectable [`backend::NetBackend`] and
//! [`backend::FactotumBackend`] traits.

#![forbid(unsafe_code)]

pub mod backend;
pub mod canvas;
pub mod engine;
pub mod icons;
pub mod layout;
pub mod model;
pub mod render;
pub mod secret;
pub mod theme;
pub mod wire;

pub use backend::{
    BackendSnapshot, DhcpStatus, FactotumBackend, LiveFactotumBackend, LiveNetBackend,
    MockFactotumBackend, MockNetBackend, NetBackend, parse_ipconfig_status, poll_snapshot,
};
pub use engine::{
    AdapterState, ContextMenu, MenuAction, NetMgr, PasswordPrompt, StatusMessage, UiAction,
    config_lines,
};
pub use layout::{Layout, ViewButton};
pub use model::{Adapter, IpMode, Media};
pub use secret::SecretString;
pub use theme::Theme;
pub use wire::{CtlKey, ScanEntry, WifiSecurity, WifiState, WifiStatus};
