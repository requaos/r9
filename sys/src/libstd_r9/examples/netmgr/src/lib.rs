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
pub mod control;
pub mod controller;
pub mod engine;
pub mod icons;
pub mod layout;
pub mod model;
pub mod policy;
pub mod render;
pub mod secret;
pub mod theme;
pub mod wire;

pub use backend::{
    BackendSnapshot, DhcpStatus, FactotumBackend, LiveFactotumBackend, LiveNetBackend,
    MockFactotumBackend, MockNetBackend, NetBackend, parse_ipconfig_status, poll_snapshot,
};
pub use control::{
    AUTO_POLL_MS, AutoStatus, ControlCommand, ControlRequest, DEFAULT_CONTROL_PATH,
    DEFAULT_STATUS_PATH, STATUS_MAX_AGE_MS, format_auto_status, format_control_request,
    parse_auto_status, parse_control_request, read_auto_status, read_control_request,
    status_is_active, wall_clock_ms, write_auto_status, write_control_request,
};
pub use controller::{Controller, ControllerEvent};
pub use engine::{
    AdapterState, ContextMenu, MenuAction, NetMgr, PasswordPrompt, StatusMessage, UiAction,
    config_lines,
};
pub use layout::{Layout, ViewButton};
pub use model::{Adapter, IpMode, Media};
pub use policy::{
    Action, CONNECT_TIMEOUT_MS, MAX_CONNECT_ATTEMPTS, ManualCommand, PolicyInput, PolicyStatus,
    SCAN_BACKOFF_INITIAL_MS, SCAN_SETTLE_MS, StickyWifiPolicy, select_known_network,
};
pub use secret::SecretString;
pub use theme::Theme;
pub use wire::{CtlKey, ScanEntry, WifiSecurity, WifiState, WifiStatus};
