//! Adapter snapshot types shared by the backends, UI model and renderer.

use crate::backend::DhcpStatus;
use crate::wire::{WifiSecurity, WifiState};

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Media {
    Wired,
    Wireless,
}

impl Media {
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim() {
            "wired" => Some(Self::Wired),
            "wireless" => Some(Self::Wireless),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Wired => "wired",
            Self::Wireless => "wireless",
        }
    }
}

impl std::fmt::Display for Media {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum IpMode {
    Dhcp,
    Static,
    #[default]
    Unknown,
}

impl IpMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dhcp => "dhcp",
            Self::Static => "static",
            Self::Unknown => "unknown",
        }
    }
}

impl std::fmt::Display for IpMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Adapter {
    pub name: String,
    pub media: Media,
    pub mac: String,
    pub link_up: bool,
    pub ipv4: Option<String>,
    pub ipv6: Option<String>,
    pub netmask: Option<String>,
    pub gateway: Option<String>,
    pub dns: Vec<String>,
    pub ip_mode: IpMode,
    pub speed_mbps: Option<u32>,
    pub rssi: Option<i32>,
    pub channel: Option<u32>,
    pub wifi_state: Option<WifiState>,
    pub essid: Option<String>,
    pub bssid: Option<String>,
    pub security: Option<WifiSecurity>,
    pub link_generation: Option<u64>,
    pub dhcp: Option<DhcpStatus>,
}

impl Adapter {
    pub fn new(name: impl Into<String>, media: Media) -> Self {
        Self {
            name: name.into(),
            media,
            mac: String::new(),
            link_up: false,
            ipv4: None,
            ipv6: None,
            netmask: None,
            gateway: None,
            dns: Vec::new(),
            ip_mode: IpMode::Unknown,
            speed_mbps: None,
            rssi: None,
            channel: None,
            wifi_state: None,
            essid: None,
            bssid: None,
            security: None,
            link_generation: None,
            dhcp: None,
        }
    }

    pub fn is_wireless(&self) -> bool {
        self.media == Media::Wireless
    }

    pub fn is_wired(&self) -> bool {
        self.media == Media::Wired
    }

    /// True when this adapter is associated/connected to `essid`.
    pub fn connected_to(&self, essid: &str) -> bool {
        self.is_wireless() && self.link_up && self.essid.as_deref() == Some(essid)
    }
}
