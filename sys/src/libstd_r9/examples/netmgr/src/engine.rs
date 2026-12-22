//! Interaction/state engine: backend snapshots, adapter expansion, Wi-Fi
//! rows, context menus, stored-credential connect flow, password prompt and
//! forget/rescan actions.

use std::collections::BTreeSet;

use crate::backend::{BackendSnapshot, FactotumBackend, NetBackend, poll_snapshot};
use crate::icons::signal_level;
use crate::layout::{DEFAULT_HEIGHT, DEFAULT_WIDTH, Layout, Rect};
use crate::model::Adapter;
use crate::secret::SecretString;
use crate::theme::Theme;
use crate::wire::{ScanEntry, WifiSecurity};

pub const MOUSE_LEFT: i32 = 1;
pub const MOUSE_RIGHT: i32 = 4;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum UiAction {
    None,
    Close,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusMessage {
    pub text: String,
    pub is_error: bool,
}

impl StatusMessage {
    pub fn info(text: impl Into<String>) -> Self {
        Self { text: text.into(), is_error: false }
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self { text: text.into(), is_error: true }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterState {
    pub adapter: Adapter,
    pub scan: Vec<ScanEntry>,
    pub scan_error: Option<String>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum MenuAction {
    Connect,
    Disconnect,
    Forget,
    Refresh,
    Exit,
}

impl MenuAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Connect => "connect",
            Self::Disconnect => "disconnect",
            Self::Forget => "forget",
            Self::Refresh => "refresh",
            Self::Exit => "exit",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextMenu {
    pub adapter: String,
    pub row: usize,
    pub essid: String,
    pub security: WifiSecurity,
    pub anchor: (i32, i32),
    pub items: Vec<MenuAction>,
    pub hover: Option<usize>,
}

#[derive(Clone, Debug)]
pub struct PasswordPrompt {
    pub adapter: String,
    pub essid: String,
    pub security: WifiSecurity,
    pub row: usize,
    pub input: SecretString,
}

impl PasswordPrompt {
    pub fn new(adapter: &str, essid: &str, security: WifiSecurity, row: usize) -> Self {
        Self {
            adapter: adapter.to_string(),
            essid: essid.to_string(),
            security,
            row,
            input: SecretString::new(""),
        }
    }

    pub fn masked(&self) -> String {
        self.input.masked()
    }
}

pub fn row_connected(adapter: &Adapter, entry: &ScanEntry) -> bool {
    entry.connected || adapter.connected_to(&entry.essid)
}

fn dash(value: Option<&str>) -> &str {
    match value {
        Some(text) if !text.is_empty() => text,
        _ => "-",
    }
}

/// Human-readable configuration/status lines shown in the expanded panel.
pub fn config_lines(adapter: &Adapter) -> Vec<String> {
    let dns = if adapter.dns.is_empty() { "-".to_string() } else { adapter.dns.join(", ") };
    let mut lines = vec![
        format!("adapter: {}", adapter.name),
        format!("type: {}", adapter.media.as_str()),
        format!("mac: {}", dash(Some(adapter.mac.as_str()))),
        format!("link: {}", if adapter.link_up { "up" } else { "down" }),
        format!("ipv4: {}", dash(adapter.ipv4.as_deref())),
        format!("ipv6: {}", dash(adapter.ipv6.as_deref())),
        format!("netmask: {}", dash(adapter.netmask.as_deref())),
        format!("gateway: {}", dash(adapter.gateway.as_deref())),
        format!("dns: {dns}"),
        format!("mode: {}", adapter.ip_mode.as_str()),
    ];
    if adapter.is_wired() {
        let speed = adapter
            .speed_mbps
            .map(|mbps| format!("{mbps} Mb/s"))
            .unwrap_or_else(|| "-".to_string());
        lines.push(format!("speed: {speed}"));
    }
    if adapter.is_wireless() {
        let state = adapter.wifi_state.map(|state| state.as_str()).unwrap_or("-");
        lines.push(format!("state: {state}"));
        lines.push(format!("ssid: {}", dash(adapter.essid.as_deref())));
        lines.push(format!("security: {}", adapter.security.map(|s| s.as_str()).unwrap_or("-")));
        lines.push(format!(
            "rssi: {}",
            adapter.rssi.map(|rssi| format!("{rssi} dBm")).unwrap_or_else(|| "-".to_string())
        ));
        lines.push(format!(
            "channel: {}",
            adapter.channel.map(|channel| channel.to_string()).unwrap_or_else(|| "-".to_string())
        ));
    }
    if let Some(dhcp) = &adapter.dhcp {
        lines.push(dhcp.summary());
        if let Some(error) = &dhcp.error
            && !dhcp.summary().contains(error)
        {
            lines.push(format!("dhcp-error: {error}"));
        }
    }
    lines
}

pub struct NetMgr {
    pub adapter_states: Vec<AdapterState>,
    pub saved: BTreeSet<String>,
    pub expanded: Option<String>,
    pub status: Option<StatusMessage>,
    pub menu: Option<ContextMenu>,
    pub prompt: Option<PasswordPrompt>,
    pub theme: Theme,
    viewport: (i32, i32),
    status_from_refresh: bool,
}

impl Default for NetMgr {
    fn default() -> Self {
        Self::new()
    }
}

impl NetMgr {
    pub fn new() -> Self {
        Self::with_theme(Theme::default())
    }

    pub fn with_theme(theme: Theme) -> Self {
        Self {
            adapter_states: Vec::new(),
            saved: BTreeSet::new(),
            expanded: None,
            status: None,
            menu: None,
            prompt: None,
            theme,
            viewport: (DEFAULT_WIDTH, DEFAULT_HEIGHT),
            status_from_refresh: false,
        }
    }

    pub fn set_theme(&mut self, theme: Theme) {
        self.theme = theme;
    }

    pub fn set_viewport(&mut self, width: i32, height: i32) {
        self.viewport = (width.max(1), height.max(1));
    }

    pub fn viewport(&self) -> (i32, i32) {
        self.viewport
    }

    pub fn layout(&self) -> Layout {
        self.layout_for(self.viewport.0, self.viewport.1)
    }

    pub fn adapter_state(&self, name: &str) -> Option<&AdapterState> {
        self.adapter_states.iter().find(|state| state.adapter.name == name)
    }

    pub fn expanded_state(&self) -> Option<&AdapterState> {
        self.adapter_state(self.expanded.as_deref()?)
    }

    pub fn apply_snapshot(&mut self, snapshot: BackendSnapshot) {
        let BackendSnapshot { adapters, scans, saved } = snapshot;
        let mut refresh_error: Option<String> = None;
        match adapters {
            Ok(list) => {
                let old = std::mem::take(&mut self.adapter_states);
                let mut new_states = Vec::new();
                for adapter in list {
                    let old_state = old.iter().find(|state| state.adapter.name == adapter.name);
                    let mut scan = old_state.map(|state| state.scan.clone()).unwrap_or_default();
                    let mut scan_error = old_state.and_then(|state| state.scan_error.clone());
                    if let Some(result) = scans.get(&adapter.name) {
                        match result {
                            Ok(entries) => {
                                scan = entries.clone();
                                scan_error = None;
                            }
                            Err(error) => scan_error = Some(error.clone()),
                        }
                    }
                    new_states.push(AdapterState { adapter, scan, scan_error });
                }
                self.adapter_states = new_states;
                if let Some(expanded) = &self.expanded
                    && self.adapter_state(expanded).is_none()
                {
                    self.expanded = None;
                }
                if let Some(prompt) = &self.prompt
                    && self.adapter_state(&prompt.adapter).is_none()
                {
                    self.prompt = None;
                }
                if let Some(menu) = &self.menu
                    && !menu.adapter.is_empty()
                    && self.adapter_state(&menu.adapter).is_none()
                {
                    self.menu = None;
                }
            }
            Err(error) => {
                refresh_error = Some(format!("refresh failed: {error}"));
            }
        }
        match saved {
            Ok(list) => {
                self.saved = list.into_iter().collect();
            }
            Err(error) => {
                if refresh_error.is_none() {
                    refresh_error = Some(format!("factotum: {error}"));
                }
            }
        }
        self.refresh_open_menu_items();
        if let Some(error) = refresh_error {
            self.status = Some(StatusMessage::error(error));
            self.status_from_refresh = true;
        } else if self.status_from_refresh {
            self.status = None;
            self.status_from_refresh = false;
        }
    }

    pub fn refresh(&mut self, net: &mut dyn NetBackend, fact: &mut dyn FactotumBackend) {
        let snapshot = poll_snapshot(net, fact);
        self.apply_snapshot(snapshot);
    }

    pub fn row_menu_actions(&self, adapter_name: &str, row: usize) -> Vec<MenuAction> {
        let Some(state) = self.adapter_state(adapter_name) else {
            return Vec::new();
        };
        let Some(entry) = state.scan.get(row) else {
            return Vec::new();
        };
        let mut items = Vec::new();
        if row_connected(&state.adapter, entry) {
            items.push(MenuAction::Disconnect);
        } else {
            items.push(MenuAction::Connect);
        }
        if self.saved.contains(&entry.essid) {
            items.push(MenuAction::Forget);
        }
        items
    }

    fn menu_actions_for(
        &self,
        adapter_name: &str,
        essid: &str,
        connected: bool,
    ) -> Vec<MenuAction> {
        let mut items = Vec::new();
        if connected {
            items.push(MenuAction::Disconnect);
        } else {
            items.push(MenuAction::Connect);
        }
        if self.saved.contains(essid) {
            items.push(MenuAction::Forget);
        }
        let _ = adapter_name;
        items
    }

    pub fn open_context_menu(
        &mut self,
        adapter_name: &str,
        row: usize,
        anchor: (i32, i32),
    ) -> bool {
        let Some(state) = self.adapter_state(adapter_name) else {
            return false;
        };
        let Some(entry) = state.scan.get(row) else {
            return false;
        };
        let connected = row_connected(&state.adapter, entry);
        let items = self.menu_actions_for(adapter_name, &entry.essid, connected);
        if items.is_empty() {
            return false;
        }
        self.menu = Some(ContextMenu {
            adapter: adapter_name.to_string(),
            row,
            essid: entry.essid.clone(),
            security: entry.security,
            anchor,
            items,
            hover: None,
        });
        true
    }

    pub fn open_window_menu(&mut self, anchor: (i32, i32)) {
        self.menu = Some(ContextMenu {
            adapter: String::new(),
            row: 0,
            essid: String::new(),
            security: WifiSecurity::Open,
            anchor,
            items: vec![MenuAction::Refresh, MenuAction::Exit],
            hover: None,
        });
    }

    fn refresh_open_menu_items(&mut self) {
        let Some(menu) = &self.menu else {
            return;
        };
        if menu.adapter.is_empty() {
            return;
        }
        let adapter_name = menu.adapter.clone();
        let essid = menu.essid.clone();
        let Some(state) = self.adapter_state(&adapter_name) else {
            self.menu = None;
            return;
        };
        let Some(entry) = state.scan.iter().find(|entry| entry.essid == essid) else {
            self.menu = None;
            return;
        };
        let connected = row_connected(&state.adapter, entry);
        let items = self.menu_actions_for(&adapter_name, &essid, connected);
        let hover = self.menu.as_ref().and_then(|menu| menu.hover);
        if let Some(menu) = &mut self.menu {
            menu.items = items;
            menu.hover = hover.filter(|index| *index < menu.items.len());
        }
    }

    pub fn row_at(&self, x: i32, y: i32) -> Option<(String, usize)> {
        let layout = self.layout();
        let row = layout.row_at(x, y)?;
        let adapter = self.expanded.clone()?;
        Some((adapter, row.index))
    }

    pub fn menu_item_index_at(&self, x: i32, y: i32) -> Option<usize> {
        let layout = self.layout();
        layout.menu.as_ref()?.items.iter().position(|item| item.rect.contains(x, y))
    }

    pub fn menu_hover(&mut self, x: i32, y: i32) {
        let hover = self.menu_item_index_at(x, y);
        if let Some(menu) = &mut self.menu {
            menu.hover = hover;
        }
    }

    pub fn menu_release(
        &mut self,
        x: i32,
        y: i32,
        net: &mut dyn NetBackend,
        fact: &mut dyn FactotumBackend,
    ) -> UiAction {
        let hover = self.menu_item_index_at(x, y);
        if let Some(menu) = &mut self.menu {
            menu.hover = hover;
        }
        match hover {
            Some(index) => self.menu_choose(index, net, fact),
            None => {
                self.menu = None;
                UiAction::None
            }
        }
    }

    pub fn menu_choose(
        &mut self,
        index: usize,
        net: &mut dyn NetBackend,
        fact: &mut dyn FactotumBackend,
    ) -> UiAction {
        let Some(menu) = self.menu.take() else {
            return UiAction::None;
        };
        let Some(action) = menu.items.get(index).cloned() else {
            return UiAction::None;
        };
        match action {
            MenuAction::Connect => {
                let security = self
                    .adapter_state(&menu.adapter)
                    .and_then(|state| state.scan.iter().find(|e| e.essid == menu.essid))
                    .map(|entry| entry.security)
                    .unwrap_or(menu.security);
                self.connect_to_entry(&menu.adapter, &menu.essid, security, net, fact);
            }
            MenuAction::Disconnect => {
                self.disconnect_adapter(&menu.adapter, net, fact);
            }
            MenuAction::Forget => {
                self.forget_essid(&menu.essid, fact);
            }
            MenuAction::Refresh => {
                self.refresh(net, fact);
                self.refresh_expanded(net, fact);
            }
            MenuAction::Exit => {
                return UiAction::Close;
            }
        }
        UiAction::None
    }

    pub fn rescan(&mut self, net: &mut dyn NetBackend) {
        let Some(name) = self.expanded.clone() else {
            return;
        };
        let Some(state) = self.adapter_state(&name) else {
            return;
        };
        if !state.adapter.is_wireless() {
            return;
        }
        match net.trigger_scan(&name) {
            Ok(()) => {
                self.status = Some(StatusMessage::info("scanning..."));
                self.status_from_refresh = false;
            }
            Err(error) => {
                self.status = Some(StatusMessage::error(format!("scan failed: {error}")));
                self.status_from_refresh = false;
            }
        }
    }

    /// Refresh button / `r` action for any expanded adapter: trigger a
    /// scan on wireless adapters, or re-poll live state on wired ones.
    pub fn refresh_expanded(&mut self, net: &mut dyn NetBackend, fact: &mut dyn FactotumBackend) {
        let Some(name) = self.expanded.clone() else {
            return;
        };
        let Some(state) = self.adapter_state(&name) else {
            return;
        };
        if state.adapter.is_wireless() {
            self.rescan(net);
        } else {
            self.refresh(net, fact);
            if !self.status_from_refresh {
                self.status = Some(StatusMessage::info("refreshed"));
                self.status_from_refresh = false;
            }
        }
    }

    pub fn press(
        &mut self,
        x: i32,
        y: i32,
        button: i32,
        net: &mut dyn NetBackend,
        fact: &mut dyn FactotumBackend,
    ) -> UiAction {
        if self.prompt.is_some() {
            return UiAction::None;
        }
        if self.menu.is_some() {
            if button == MOUSE_LEFT {
                if let Some(index) = self.menu_item_index_at(x, y) {
                    return self.menu_choose(index, net, fact);
                }
                self.menu = None;
                return UiAction::None;
            }
            if button == MOUSE_RIGHT {
                self.menu = None;
                if let Some((adapter, row)) = self.row_at(x, y) {
                    self.open_context_menu(&adapter, row, (x, y));
                } else {
                    self.open_window_menu((x, y));
                }
                return UiAction::None;
            }
        }
        if button == MOUSE_LEFT {
            let layout = self.layout();
            if let Some(tile) = layout.tile_at(x, y).cloned() {
                if self.expanded.as_deref() == Some(tile.adapter.as_str()) {
                    self.expanded = None;
                } else {
                    self.expanded = Some(tile.adapter.clone());
                }
                self.menu = None;
                return UiAction::None;
            }
            if let Some(panel) = &layout.panel
                && let Some(rescan) = panel.rescan
                && rescan.contains(x, y)
            {
                self.refresh_expanded(net, fact);
                return UiAction::None;
            }
            return UiAction::None;
        }
        if button == MOUSE_RIGHT {
            if let Some((adapter, row)) = self.row_at(x, y) {
                self.open_context_menu(&adapter, row, (x, y));
            } else {
                self.open_window_menu((x, y));
            }
            return UiAction::None;
        }
        UiAction::None
    }

    pub fn handle_key(
        &mut self,
        ch: char,
        net: &mut dyn NetBackend,
        fact: &mut dyn FactotumBackend,
    ) -> UiAction {
        if self.prompt.is_some() {
            match ch {
                '\r' | '\n' => self.prompt_submit(net, fact),
                '\u{1b}' => self.prompt_cancel(),
                '\u{7f}' | '\u{08}' => self.prompt_backspace(),
                ch if ch >= ' ' && ch != '\u{7f}' => self.prompt_push_char(ch),
                _ => {}
            }
            return UiAction::None;
        }
        match ch {
            'q' | 'Q' | '\u{1b}' | '\u{03}' | '\u{04}' | '\u{7f}' => UiAction::Close,
            'r' | 'R' => {
                self.refresh_expanded(net, fact);
                UiAction::None
            }
            _ => UiAction::None,
        }
    }

    pub fn prompt_masked(&self) -> Option<String> {
        self.prompt.as_ref().map(PasswordPrompt::masked)
    }

    pub fn prompt_push_char(&mut self, ch: char) {
        if let Some(prompt) = &mut self.prompt {
            prompt.input.push_char(ch);
        }
    }

    pub fn prompt_backspace(&mut self) {
        if let Some(prompt) = &mut self.prompt {
            prompt.input.pop_char();
        }
    }

    pub fn prompt_cancel(&mut self) {
        self.prompt = None;
    }

    pub fn prompt_submit(&mut self, net: &mut dyn NetBackend, fact: &mut dyn FactotumBackend) {
        let Some(prompt_ref) = self.prompt.as_ref() else {
            return;
        };
        if prompt_ref.input.is_empty() {
            self.status = Some(StatusMessage::error("password required"));
            self.status_from_refresh = false;
            return;
        }
        let prompt = self.prompt.take().expect("checked above");
        if let Err(error) = fact.store(&prompt.essid, &prompt.input) {
            self.status = Some(StatusMessage::error(format!("factotum: {error}")));
            self.status_from_refresh = false;
            self.prompt = Some(prompt);
            return;
        }
        let secret = match fact.retrieve(&prompt.essid) {
            Ok(secret) => secret,
            Err(_) => prompt.input.clone(),
        };
        match fact.list_saved() {
            Ok(list) => self.saved = list.into_iter().collect(),
            Err(_) => {
                self.saved.insert(prompt.essid.clone());
            }
        }
        self.refresh_open_menu_items();
        self.do_connect(&prompt.adapter, &prompt.essid, prompt.security, Some(&secret), net, fact);
    }

    pub fn connect_to_row(
        &mut self,
        adapter_name: &str,
        row: usize,
        net: &mut dyn NetBackend,
        fact: &mut dyn FactotumBackend,
    ) {
        let Some(state) = self.adapter_state(adapter_name) else {
            self.status = Some(StatusMessage::error(format!("no adapter {adapter_name}")));
            self.status_from_refresh = false;
            return;
        };
        let Some(entry) = state.scan.get(row).cloned() else {
            self.status = Some(StatusMessage::error("network not found"));
            self.status_from_refresh = false;
            return;
        };
        self.connect_to_entry(adapter_name, &entry.essid, entry.security, net, fact);
    }

    pub fn connect_to_entry(
        &mut self,
        adapter_name: &str,
        essid: &str,
        security: WifiSecurity,
        net: &mut dyn NetBackend,
        fact: &mut dyn FactotumBackend,
    ) {
        self.menu = None;
        if security == WifiSecurity::Open {
            self.do_connect(adapter_name, essid, security, None, net, fact);
            return;
        }
        match fact.list_saved() {
            Ok(list) => {
                self.saved = list.into_iter().collect();
                if self.saved.contains(essid) {
                    match fact.retrieve(essid) {
                        Ok(secret) => {
                            self.do_connect(
                                adapter_name,
                                essid,
                                security,
                                Some(&secret),
                                net,
                                fact,
                            );
                        }
                        Err(error) => {
                            self.status = Some(StatusMessage::error(format!("factotum: {error}")));
                            self.status_from_refresh = false;
                        }
                    }
                } else {
                    self.prompt = Some(PasswordPrompt::new(adapter_name, essid, security, 0));
                }
            }
            Err(error) => {
                self.status = Some(StatusMessage::error(format!("factotum: {error}")));
                self.status_from_refresh = false;
            }
        }
    }

    fn do_connect(
        &mut self,
        adapter_name: &str,
        essid: &str,
        security: WifiSecurity,
        psk: Option<&SecretString>,
        net: &mut dyn NetBackend,
        fact: &mut dyn FactotumBackend,
    ) {
        self.prompt = None;
        self.menu = None;
        match net.connect_wifi(adapter_name, essid, security, psk) {
            Ok(()) => {
                self.status = Some(StatusMessage::info(format!("connected to {essid}")));
                self.status_from_refresh = false;
            }
            Err(error) => {
                self.status = Some(StatusMessage::error(format!("connect failed: {error}")));
                self.status_from_refresh = false;
            }
        }
        self.refresh(net, fact);
    }

    pub fn disconnect_adapter(
        &mut self,
        adapter_name: &str,
        net: &mut dyn NetBackend,
        fact: &mut dyn FactotumBackend,
    ) {
        self.menu = None;
        match net.disconnect_wifi(adapter_name) {
            Ok(()) => {
                self.status = Some(StatusMessage::info("disconnected"));
                self.status_from_refresh = false;
            }
            Err(error) => {
                self.status = Some(StatusMessage::error(format!("disconnect failed: {error}")));
                self.status_from_refresh = false;
            }
        }
        self.refresh(net, fact);
    }

    pub fn forget_essid(&mut self, essid: &str, fact: &mut dyn FactotumBackend) {
        match fact.forget(essid) {
            Ok(()) => {
                self.saved.remove(essid);
                if let Ok(list) = fact.list_saved() {
                    self.saved = list.into_iter().collect();
                }
                self.status = Some(StatusMessage::info(format!("forgot {essid}")));
                self.status_from_refresh = false;
            }
            Err(error) => {
                self.status = Some(StatusMessage::error(format!("forget failed: {error}")));
                self.status_from_refresh = false;
            }
        }
        self.refresh_open_menu_items();
        if let Some(menu) = &self.menu
            && menu.items.is_empty()
        {
            self.menu = None;
        }
    }

    pub fn signal_level_for_row(&self, row: usize) -> Option<u8> {
        let state = self.expanded_state()?;
        state.scan.get(row).map(|entry| signal_level(entry.rssi))
    }

    /// Text summary used by `netmgr --once` (never includes secrets).
    pub fn summary_text(&self) -> String {
        let mut out = String::new();
        for state in &self.adapter_states {
            for line in config_lines(&state.adapter) {
                out.push_str(&line);
                out.push('\n');
            }
            if state.adapter.is_wireless() {
                for entry in &state.scan {
                    let marker = if entry.connected { "*" } else { " " };
                    let saved = if self.saved.contains(&entry.essid) { " saved" } else { "" };
                    out.push_str(&format!(
                        "  {marker} {} {} rssi={} ch={} level={}{}\n",
                        entry.essid,
                        entry.security.as_str(),
                        entry.rssi,
                        entry.channel,
                        signal_level(entry.rssi),
                        saved
                    ));
                }
            }
            out.push('\n');
        }
        if !self.saved.is_empty() {
            out.push_str(&format!(
                "saved credentials: {}\n",
                self.saved.iter().cloned().collect::<Vec<_>>().join(", ")
            ));
        }
        out
    }
}

/// Click helper for tests and callers that work in a single left-click step.
pub fn tile_center_matches(rect: Rect, x: i32, y: i32) -> bool {
    rect.contains(x, y)
}
