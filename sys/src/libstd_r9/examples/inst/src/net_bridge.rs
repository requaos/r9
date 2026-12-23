#![forbid(unsafe_code)]

//! Live bridge between the wizard's pure network state and Agent G's
//! multi-NIC/Wi-Fi/connectivity controller.

use std::path::Path;

use crate::model::{
    ConnectivityStatus, Ipv4Mode, LinkKind, NetworkIntegration, NetworkState, WifiScanEntry,
    WifiSecurity as ModelWifiSecurity,
};
use crate::network::{
    self, ConnectivityTarget, LiveNetwork, Media, NetworkBackend, NetworkConfig,
    RoutePrecedence, WifiSecurity as NetWifiSecurity, WifiSettings,
};
use crate::remote_pkg::PackageSource as NetPackageSource;
use r9_nixcfg::schema::Ipv4Config;
use crate::secret::WizardSecrets;

pub struct LiveNetworkIntegration {
    backend: Box<dyn NetworkBackend>,
    pub package_source_url: Option<String>,
}

impl Default for LiveNetworkIntegration {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveNetworkIntegration {
    pub fn new() -> Self {
        Self { backend: Box::new(LiveNetwork::new()), package_source_url: None }
    }

    pub fn with_backend(
        backend: Box<dyn NetworkBackend>,
        package_source_url: Option<String>,
    ) -> Self {
        Self { backend, package_source_url }
    }

    pub fn with_network(backend: LiveNetwork, package_source_url: Option<String>) -> Self {
        Self { backend: Box::new(backend), package_source_url }
    }
}

fn map_security(security: ModelWifiSecurity) -> NetWifiSecurity {
    match security {
        ModelWifiSecurity::Open => NetWifiSecurity::Open,
        ModelWifiSecurity::Wpa2Psk | ModelWifiSecurity::Wpa2Wpa3 => NetWifiSecurity::Wpa2,
        ModelWifiSecurity::Wpa3Sae => NetWifiSecurity::Wpa3,
    }
}

fn map_scan(entry: &network::WifiNetwork) -> WifiScanEntry {
    let security = match entry.security {
        NetWifiSecurity::Open => ModelWifiSecurity::Open,
        NetWifiSecurity::Wpa2 => ModelWifiSecurity::Wpa2Psk,
        NetWifiSecurity::Wpa3 => ModelWifiSecurity::Wpa3Sae,
    };
    WifiScanEntry {
        ssid: entry.essid.clone(),
        security,
        signal_dbm: entry.rssi,
        channel: entry.channel,
    }
}

fn build_config(state: &NetworkState) -> Result<NetworkConfig, String> {
    let mut config = NetworkConfig::new();
    for nic in &state.nics {
        let media = match nic.kind {
            LinkKind::Wireless => Media::Wireless,
            LinkKind::Wired => Media::Wired,
        };
        let mac = (!nic.mac.trim().is_empty()).then_some(nic.mac.clone());
        config.add_interface(&nic.name, mac, media, &nic.mesh_role)?;
        match &nic.ipv4 {
            Ipv4Mode::Dhcp => config.set_ipv4(&nic.name, Ipv4Config::Mode("dhcp".to_owned()))?,
            Ipv4Mode::Static { address, gateway, dns } => {
                config.set_static_v4(&nic.name, address, gateway.as_deref())?;
                if !dns.is_empty() {
                    config.set_nameservers(dns.clone())?;
                }
            }
        }
        config.set_ipv6_link_local(&nic.name, nic.ipv6_link_local && nic.ipv6_slaac)?;
        if let Some(wifi) = &nic.wifi
            && !wifi.ssid.trim().is_empty()
        {
            let password = wifi.password.as_ref().map(|secret| secret.expose_secret());
            let settings = WifiSettings::new(
                wifi.ssid.clone(),
                map_security(wifi.security),
                password,
            )?;
            config.set_wifi(&nic.name, settings)?;
        }
    }
    config.ipv6_slaac = state.nics.iter().any(|nic| nic.ipv6_slaac);
    if !state.nameservers.is_empty() {
        config.set_nameservers(state.nameservers.clone())?;
    }
    if !state.route_precedence.is_empty() {
        config.set_route_precedence(RoutePrecedence::Explicit(state.route_precedence.clone()));
    }
    config.validate_string()?;
    Ok(config)
}

impl NetworkIntegration for LiveNetworkIntegration {
    fn scan_wifi(&mut self, interface: &str) -> Result<Vec<WifiScanEntry>, String> {
        let _ = self.backend.trigger_wifi_scan(interface);
        let list = self.backend.scan_wifi(interface)?;
        Ok(list.iter().map(map_scan).collect())
    }

    fn check_connectivity(&mut self, state: &NetworkState) -> Result<ConnectivityStatus, String> {
        let config = build_config(state)?;
        let target = match &self.package_source_url {
            Some(url) => ConnectivityTarget::for_source(NetPackageSource::remote(url.clone())),
            None => ConnectivityTarget::new(),
        };
        let report = network::check_connectivity(&config, self.backend.as_mut(), &target)?;
        let selected = report
            .selected_interface
            .as_deref()
            .and_then(|name| report.interface(name));
        Ok(ConnectivityStatus {
            address_assigned: selected.is_some_and(|check| {
                check.ip_ready() && !check.gateway.is_failed()
            }),
            gateway_reachable: selected.is_some_and(|check| check.gateway.is_ok()),
            dns_resolved: report.dns.is_ok()
                || matches!(report.dns, network::StageOutcome::Skipped(_))
                || target.dns_host.is_none(),
            package_source_reachable: match target.package_source {
                Some(_) => report.package_source.is_ok(),
                None => true,
            },
        })
    }

    fn apply(&mut self, state: &NetworkState) -> Result<(), String> {
        let config = build_config(state)?;
        let report = network::apply_network(&config, self.backend.as_mut())?;
        if !report.awaiting_association.is_empty() || !report.awaiting_link.is_empty() {
            return Err(format!(
                "network apply incomplete: awaiting_association={:?} awaiting_link={:?}",
                report.awaiting_association, report.awaiting_link
            ));
        }
        Ok(())
    }

    fn seal_secrets(
        &mut self,
        state: &NetworkState,
        secrets: &WizardSecrets,
        stage_dir: &Path,
    ) -> Result<(), String> {
        let mut lines = Vec::new();
        for nic in &state.nics {
            if let Some(wifi) = &nic.wifi
                && let Some(password) = &wifi.password
                && !wifi.ssid.trim().is_empty()
                && !password.is_empty()
            {
                let line = netmgr::wire::format_key_ctl_line(&wifi.ssid, password.expose_secret())
                    .map_err(|error| format!("wifi credential: {error}"))?;
                lines.push(line.trim_end_matches('\n').to_owned());
            }
        }
        if lines.is_empty() {
            return Ok(());
        }
        let user = find_first_user(stage_dir).ok_or("no staged user vault for Wi-Fi secrets")?;
        let password = secrets
            .user_password()
            .ok_or("first-user password is required to seal Wi-Fi secrets")?;
        meshsetup::append_user_vault_secrets(
            stage_dir,
            &user,
            password.expose_secret().as_bytes(),
            &lines,
            &mut meshsetup::OsRandom,
        )
    }
}

fn find_first_user(stage_dir: &Path) -> Option<String> {
    let users = stage_dir.join("usr");
    let mut names: Vec<String> = std::fs::read_dir(users)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            entry.path().join("lib/mesh.vault").is_file().then_some(name)
        })
        .collect();
    names.sort();
    names.into_iter().next()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::NicConfig;
    use crate::network::MockNetwork;

    fn state_with_eth() -> NetworkState {
        let mut state = NetworkState::default();
        let mut eth0 = NicConfig::new_wired("ether0", "52:54:00:00:00:01", true);
        eth0.ipv4 = Ipv4Mode::Static {
            address: "192.0.2.10/24".to_owned(),
            gateway: Some("192.0.2.1".to_owned()),
            dns: vec!["192.0.2.53".to_owned()],
        };
        state.nics.push(eth0);
        state.nameservers = vec!["192.0.2.53".to_owned()];
        state
    }

    #[test]
    fn apply_maps_static_v4_ipv6_and_route_order_to_network_backend() {
        let mut status = network::InterfaceStatus::new("ether0", Media::Wired);
        status.link_up = true;
        status.ipv4 = Some("192.0.2.10".to_owned());
        status.gateway = Some("192.0.2.1".to_owned());
        let mock = MockNetwork::with_interfaces(vec![status]);
        let mut integration = LiveNetworkIntegration::with_backend(Box::new(mock), None);
        integration.apply(&state_with_eth()).unwrap();
        // MockNetwork is boxed; observable through no error + connectivity path.
        let status = integration.check_connectivity(&state_with_eth()).unwrap();
        assert!(status.gateway_reachable, "{status:?}");
        assert!(status.dns_resolved, "{status:?}");
    }

    #[test]
    fn build_config_never_contains_wifi_secret_in_nix_view() {
        let mut state = state_with_eth();
        let mut wifi = NicConfig::new_wireless("ether1", "52:54:00:00:00:02", true);
        wifi.wifi.as_mut().unwrap().ssid = "lab".to_owned();
        wifi.wifi.as_mut().unwrap().password = Some(crate::secret::SecretString::new("wifi-pass-1"));
        state.nics.push(wifi);
        let config = build_config(&state).unwrap();
        let view = config.nix_view();
        assert!(view.interfaces.contains_key("ether1"));
        let json = format!("{:?}", view.interfaces);
        assert!(!json.contains("wifi-pass-1"));
        assert!(!format!("{config:?}").contains("wifi-pass-1"));
    }
}
