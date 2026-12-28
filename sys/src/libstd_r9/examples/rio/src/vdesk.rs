//! The virtual desktop registry behind `/dev/wsys/vdesk` and `vdbar`:
//! local slots, remote `rio` exports, dock struts and the desktop work area.

use std::collections::{BTreeMap, VecDeque};
use std::fmt::Write as _;

use crate::window::{WinId, WindowManager};

/// A desktop slot identifier.
pub type VdeskId = u32;
/// The most slots `vdbar` will show.
pub const MAX_VDESK_SLOTS: usize = 64;
/// Struts are clamped to this many pixels.
pub const MAX_STRUT_PX: u32 = 128;

/// Which screen edge a dock owns.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum StrutEdge {
    /// The top edge.
    Top,
    /// The bottom edge.
    Bottom,
}

/// A reserved strip along a screen edge.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct DockStrut {
    /// The window that reserved it.
    pub owner_win: WinId,
    /// The edge.
    pub edge: StrutEdge,
    /// The thickness in pixels.
    pub thickness_px: u32,
}

/// A usable screen rectangle.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ScreenRect {
    /// Left edge.
    pub x: i32,
    /// Top edge.
    pub y: i32,
    /// Width.
    pub w: u32,
    /// Height.
    pub h: u32,
}

/// A remote desktop's transport health.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoteLinkState {
    /// The `9P2000.aead` session is mounted and answering.
    Connected,
    /// Canonical `MeshBeacon` discovery reports the peer unhealthy.
    Stale,
    /// The transport closed.
    Disconnected,
}

/// What backs a slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SlotBackend {
    /// A local workspace.
    Local {
        /// Back-to-front windows on it.
        z_order: Vec<WinId>,
        /// The last keyboard focus on it.
        focused_win: Option<WinId>,
    },
    /// A mounted remote `rio`.
    Remote {
        /// The `/srv` or `/n` path.
        target_endpoint: String,
        /// The link state.
        state: RemoteLinkState,
        /// The window count reported by the peer.
        remote_window_count: usize,
        /// The `#G` resource backing its scanout.
        venus_surface_id: u32,
    },
}

/// One desktop slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VdeskSlot {
    /// The slot's stable number.
    pub id: VdeskId,
    /// The label `vdbar` draws.
    pub label: String,
    /// The slot's backend.
    pub backend: SlotBackend,
}

impl VdeskSlot {
    /// The wire word for the slot's kind.
    pub fn kind_wire_tag(&self) -> &'static str {
        match &self.backend {
            SlotBackend::Local { .. } => "local",
            SlotBackend::Remote { state: RemoteLinkState::Connected, .. } => "remote",
            SlotBackend::Remote { state: RemoteLinkState::Stale, .. } => "remote-stale",
            SlotBackend::Remote { state: RemoteLinkState::Disconnected, .. } => "remote-disc",
        }
    }

    /// The number of windows on the slot.
    pub fn window_count(&self) -> usize {
        match &self.backend {
            SlotBackend::Local { z_order, .. } => z_order.len(),
            SlotBackend::Remote { remote_window_count, .. } => *remote_window_count,
        }
    }

    /// The wire target field.
    pub fn target_wire_str(&self) -> &str {
        match &self.backend {
            SlotBackend::Local { .. } => "-",
            SlotBackend::Remote { target_endpoint, .. } => target_endpoint.as_str(),
        }
    }
}

/// What the compositor or remote transport must do after a control script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VdeskEffect {
    /// Focus returned to a local slot.
    ActivatedLocal {
        /// The slot.
        slot_id: VdeskId,
        /// The window to restore focus to.
        restore_focus: Option<WinId>,
        /// The remote slot that was paused, if any.
        paused_remote: Option<VdeskId>,
    },
    /// A remote viewport came to the foreground.
    ActivatedRemote {
        /// The slot.
        slot_id: VdeskId,
        /// The endpoint.
        endpoint: String,
        /// Its new work area.
        work_area: ScreenRect,
        /// The remote slot that was paused.
        paused_prev_remote: Option<VdeskId>,
    },
    /// Dial and mount a remote slot.
    SpawnRemoteMount {
        /// The slot.
        slot_id: VdeskId,
        /// The endpoint.
        endpoint: String,
        /// The work area to stream.
        work_area: ScreenRect,
    },
    /// Tear a remote session down.
    TeardownRemote {
        /// The slot.
        slot_id: VdeskId,
    },
}

/// The slot registry.
pub struct VdeskManager {
    next_id: VdeskId,
    visual_order: Vec<VdeskId>,
    slots: BTreeMap<VdeskId, VdeskSlot>,
    active_slot: VdeskId,
    sticky_z_order: Vec<WinId>,
    nofocus_windows: BTreeMap<WinId, bool>,
    struts: Vec<DockStrut>,
    physical_w: u32,
    physical_h: u32,
    qid_vers: u64,
    parked_readers: VecDeque<u16>,
}

impl VdeskManager {
    /// A registry with one local slot, `1`, named `main`.
    pub fn new(physical_w: u32, physical_h: u32) -> Self {
        let mut slots = BTreeMap::new();
        slots.insert(
            1,
            VdeskSlot {
                id: 1,
                label: String::from("main"),
                backend: SlotBackend::Local { z_order: Vec::new(), focused_win: None },
            },
        );
        Self {
            next_id: 2,
            visual_order: vec![1],
            slots,
            active_slot: 1,
            sticky_z_order: Vec::new(),
            nofocus_windows: BTreeMap::new(),
            struts: Vec::new(),
            physical_w: physical_w.max(1),
            physical_h: physical_h.max(1),
            qid_vers: 1,
            parked_readers: VecDeque::new(),
        }
    }

    /// Update the physical screen dimensions after a host display resize.
    pub fn set_screen_size(&mut self, physical_w: u32, physical_h: u32) {
        self.physical_w = physical_w.max(1);
        self.physical_h = physical_h.max(1);
    }

    /// The version bumped by every observable change.
    pub fn qid_vers(&self) -> u64 {
        self.qid_vers
    }

    /// The displayed slot.
    pub fn active_slot_id(&self) -> VdeskId {
        self.active_slot
    }

    /// Whether a slot exists.
    pub fn has_slot(&self, id: VdeskId) -> bool {
        self.slots.contains_key(&id)
    }

    fn bump_version(&mut self) {
        self.qid_vers = self.qid_vers.wrapping_add(1);
    }

    /// Park a blocking `Tread` tag until the next version bump.
    pub fn park_reader_tag(&mut self, tag: u16) {
        if !self.parked_readers.contains(&tag) {
            self.parked_readers.push_back(tag);
        }
    }

    /// Cancel a parked read.
    pub fn cancel_reader_tag(&mut self, tag: u16) -> bool {
        match self.parked_readers.iter().position(|&t| t == tag) {
            Some(pos) => {
                self.parked_readers.remove(pos);
                true
            }
            None => false,
        }
    }

    /// Take the tags whose read may now complete.
    pub fn drain_ready_readers(&mut self) -> Vec<u16> {
        self.parked_readers.drain(..).collect()
    }

    /// The desktop minus dock struts.
    pub fn work_area(&self) -> ScreenRect {
        let mut top_inset = 0;
        let mut bottom_inset = 0;
        for strut in &self.struts {
            match strut.edge {
                StrutEdge::Top => top_inset = top_inset.max(strut.thickness_px),
                StrutEdge::Bottom => bottom_inset = bottom_inset.max(strut.thickness_px),
            }
        }
        let consumed = top_inset.saturating_add(bottom_inset);
        ScreenRect {
            x: 0,
            y: top_inset as i32,
            w: self.physical_w,
            h: self.physical_h.saturating_sub(consumed).max(64),
        }
    }

    /// The `/dev/wsys/vdesk` table.
    pub fn format_vdesk_table(&self) -> String {
        let mut out = String::with_capacity(self.visual_order.len() * 48);
        for &id in &self.visual_order {
            if let Some(slot) = self.slots.get(&id) {
                let active = if id == self.active_slot { '*' } else { '-' };
                let _ = writeln!(
                    out,
                    "{} {} {} {} {} {}",
                    slot.id,
                    slot.kind_wire_tag(),
                    active,
                    slot.window_count(),
                    slot.target_wire_str(),
                    slot.label
                );
            }
        }
        out
    }

    /// Register a new window on the displayed local slot, or the first
    /// local slot when a remote desktop is displayed.
    pub fn attach_new_window(&mut self, win_id: WinId) -> VdeskId {
        let target = match self.slots.get(&self.active_slot) {
            Some(VdeskSlot { backend: SlotBackend::Local { .. }, .. }) => self.active_slot,
            _ => self
                .visual_order
                .iter()
                .copied()
                .find(|id| {
                    matches!(
                        self.slots.get(id),
                        Some(VdeskSlot { backend: SlotBackend::Local { .. }, .. })
                    )
                })
                .unwrap_or(1),
        };
        let focusable = !self.is_nofocus(win_id);
        if let Some(VdeskSlot { backend: SlotBackend::Local { z_order, focused_win }, .. }) =
            self.slots.get_mut(&target)
        {
            z_order.push(win_id);
            if focusable {
                *focused_win = Some(win_id);
            }
        }
        self.bump_version();
        target
    }

    /// Forget a closed window.
    pub fn remove_window(&mut self, win_id: WinId) {
        self.sticky_z_order.retain(|&w| w != win_id);
        self.nofocus_windows.remove(&win_id);
        self.struts.retain(|s| s.owner_win != win_id);
        for slot in self.slots.values_mut() {
            if let SlotBackend::Local { z_order, focused_win } = &mut slot.backend {
                z_order.retain(|&w| w != win_id);
                if *focused_win == Some(win_id) {
                    *focused_win = z_order
                        .iter()
                        .rev()
                        .copied()
                        .find(|&w| !self.nofocus_windows.get(&w).copied().unwrap_or(false));
                }
            }
        }
        self.bump_version();
    }

    /// Mark a window sticky or return it to the displayed local slot.
    pub fn set_sticky(&mut self, win_id: WinId, sticky: bool) {
        if sticky {
            for slot in self.slots.values_mut() {
                if let SlotBackend::Local { z_order, focused_win } = &mut slot.backend {
                    z_order.retain(|&w| w != win_id);
                    if *focused_win == Some(win_id) {
                        *focused_win = z_order.last().copied();
                    }
                }
            }
            if !self.sticky_z_order.contains(&win_id) {
                self.sticky_z_order.push(win_id);
            }
        } else {
            self.sticky_z_order.retain(|&w| w != win_id);
            self.attach_new_window(win_id);
        }
        self.bump_version();
    }

    /// Remember whether clicks focus a window.
    pub fn set_nofocus(&mut self, win_id: WinId, nofocus: bool) {
        self.nofocus_windows.insert(win_id, nofocus);
    }

    /// Whether clicks do not focus a window.
    pub fn is_nofocus(&self, win_id: WinId) -> bool {
        self.nofocus_windows.get(&win_id).copied().unwrap_or(false)
    }

    /// Reserve a dock strip; zero releases it.
    pub fn set_strut(&mut self, owner_win: WinId, edge: StrutEdge, thickness_px: u32) {
        let clamped = thickness_px.min(MAX_STRUT_PX);
        self.struts.retain(|s| s.owner_win != owner_win);
        if clamped > 0 {
            self.struts.push(DockStrut { owner_win, edge, thickness_px: clamped });
        }
        self.bump_version();
    }

    /// Focus a slot.  Its local window is restored, or a remote mount is
    /// requested.
    pub fn focus_slot(&mut self, target: VdeskId) -> Result<VdeskEffect, &'static str> {
        if !self.slots.contains_key(&target) {
            return Err("Ebadarg: unknown vdesk slot id");
        }
        if self.active_slot == target {
            return Ok(VdeskEffect::ActivatedLocal {
                slot_id: target,
                restore_focus: None,
                paused_remote: None,
            });
        }
        let paused = match self.slots.get(&self.active_slot) {
            Some(VdeskSlot { backend: SlotBackend::Remote { .. }, .. }) => Some(self.active_slot),
            _ => None,
        };
        self.active_slot = target;
        self.bump_version();
        let work_area = self.work_area();
        match self.slots.get(&target).map(|s| s.backend.clone()) {
            Some(SlotBackend::Local { focused_win, .. }) => Ok(VdeskEffect::ActivatedLocal {
                slot_id: target,
                restore_focus: focused_win,
                paused_remote: paused,
            }),
            Some(SlotBackend::Remote { target_endpoint, .. }) => Ok(VdeskEffect::ActivatedRemote {
                slot_id: target,
                endpoint: target_endpoint,
                work_area,
                paused_prev_remote: paused,
            }),
            None => Err("Ebadarg: slot missing"),
        }
    }

    /// Record the focused window inside its local slot.
    pub fn focus_within_slot(&mut self, win_id: WinId) {
        let focusable = !self.is_nofocus(win_id);
        for slot in self.slots.values_mut() {
            if let SlotBackend::Local { z_order, focused_win } = &mut slot.backend
                && z_order.contains(&win_id)
            {
                if focusable {
                    *focused_win = Some(win_id);
                }
                return;
            }
        }
    }

    /// Move a window to a local slot.
    pub fn move_window_to_slot(&mut self, win_id: WinId, dst: VdeskId) -> Result<(), &'static str> {
        if self.sticky_z_order.contains(&win_id) {
            return Err("sticky window belongs to all desktops");
        }
        match self.slots.get(&dst) {
            Some(VdeskSlot { backend: SlotBackend::Local { .. }, .. }) => {}
            Some(VdeskSlot { backend: SlotBackend::Remote { .. }, .. }) => {
                return Err("Eperm: use migctl migrate for cross-node window migration");
            }
            None => return Err("Ebadarg: unknown vdesk id"),
        }
        for slot in self.slots.values_mut() {
            if let SlotBackend::Local { z_order, focused_win } = &mut slot.backend {
                z_order.retain(|&w| w != win_id);
                if *focused_win == Some(win_id) {
                    *focused_win = z_order.last().copied();
                }
            }
        }
        let focusable = !self.is_nofocus(win_id);
        if let Some(VdeskSlot { backend: SlotBackend::Local { z_order, focused_win }, .. }) =
            self.slots.get_mut(&dst)
        {
            z_order.push(win_id);
            if focusable {
                *focused_win = Some(win_id);
            }
        }
        self.bump_version();
        Ok(())
    }

    /// The draw list: the active local slot's windows then sticky windows.
    pub fn visible_client_windows(&self) -> Vec<WinId> {
        let mut out = Vec::new();
        if let Some(VdeskSlot { backend: SlotBackend::Local { z_order, .. }, .. }) =
            self.slots.get(&self.active_slot)
        {
            out.extend_from_slice(z_order);
        }
        out.extend_from_slice(&self.sticky_z_order);
        out
    }

    /// Update a remote slot's health or reported window count.
    pub fn update_remote_status(
        &mut self,
        slot_id: VdeskId,
        state: RemoteLinkState,
        remote_window_count: usize,
        venus_surface_id: u32,
    ) {
        if let Some(VdeskSlot {
            backend:
                SlotBackend::Remote {
                    state: current_state,
                    remote_window_count: current_count,
                    venus_surface_id: current_surface,
                    ..
                },
            ..
        }) = self.slots.get_mut(&slot_id)
            && (*current_state != state
                || *current_count != remote_window_count
                || *current_surface != venus_surface_id)
        {
            *current_state = state;
            *current_count = remote_window_count;
            *current_surface = venus_surface_id;
            self.bump_version();
        }
    }

    /// Execute newline-delimited `/dev/wsys/vdesk` commands.
    pub fn execute_control_script(&mut self, script: &str) -> Result<Vec<VdeskEffect>, String> {
        let mut effects = Vec::new();
        for raw in script.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(effect) = self.execute_single_cmd(line)? {
                effects.push(effect);
            }
        }
        Ok(effects)
    }

    fn execute_single_cmd(&mut self, line: &str) -> Result<Option<VdeskEffect>, String> {
        let mut parts = line.splitn(3, ' ');
        let verb = parts.next().unwrap_or("");
        match verb {
            "focus" => {
                let arg = parts.next().ok_or("Ebadarg: focus requires <id|next|prev>")?;
                let target = match arg {
                    "next" => self.adjacent_slot(1),
                    "prev" => self.adjacent_slot(-1),
                    number => number
                        .parse::<VdeskId>()
                        .map_err(|_| String::from("Ebadarg: invalid slot id"))?,
                };
                self.focus_slot(target).map(Some).map_err(str::to_owned)
            }
            "new" | "newfocus" => {
                let kind = parts.next().ok_or("Ebadarg: expected 'local'")?;
                if kind != "local" {
                    return Err("Ebadarg: use 'mount <srv> <label>' for remote desktops".into());
                }
                if self.visual_order.len() >= MAX_VDESK_SLOTS {
                    return Err("Enomem: maximum 64 desktop slots reached".into());
                }
                let label = sanitize_label(parts.next().unwrap_or("desk"), self.next_id);
                let id = self.next_id;
                self.next_id += 1;
                self.slots.insert(
                    id,
                    VdeskSlot {
                        id,
                        label,
                        backend: SlotBackend::Local { z_order: Vec::new(), focused_win: None },
                    },
                );
                self.visual_order.push(id);
                self.bump_version();
                if verb == "newfocus" {
                    self.focus_slot(id).map(Some).map_err(str::to_owned)
                } else {
                    Ok(None)
                }
            }
            "mount" => {
                if self.visual_order.len() >= MAX_VDESK_SLOTS {
                    return Err("Enomem: maximum 64 desktop slots reached".into());
                }
                let endpoint = parts.next().ok_or("Ebadarg: mount requires <srv_path>")?;
                if !endpoint.starts_with('/') {
                    return Err(
                        "Ebadarg: remote endpoint must be an absolute /srv or /n path".into()
                    );
                }
                if let Some((&id, _)) = self.slots.iter().find(|(_, slot)| {
                    matches!(&slot.backend, SlotBackend::Remote { target_endpoint, .. }
                        if target_endpoint == endpoint)
                }) {
                    return Ok(Some(VdeskEffect::SpawnRemoteMount {
                        slot_id: id,
                        endpoint: endpoint.to_string(),
                        work_area: self.work_area(),
                    }));
                }
                let id = self.next_id;
                self.next_id += 1;
                let label = sanitize_label(parts.next().unwrap_or("remote"), id);
                self.slots.insert(
                    id,
                    VdeskSlot {
                        id,
                        label,
                        backend: SlotBackend::Remote {
                            target_endpoint: endpoint.to_string(),
                            state: RemoteLinkState::Disconnected,
                            remote_window_count: 0,
                            venus_surface_id: 0,
                        },
                    },
                );
                self.visual_order.push(id);
                self.bump_version();
                Ok(Some(VdeskEffect::SpawnRemoteMount {
                    slot_id: id,
                    endpoint: endpoint.to_string(),
                    work_area: self.work_area(),
                }))
            }
            "reconnect" => {
                let id = parts
                    .next()
                    .ok_or("Ebadarg: reconnect requires <id>")?
                    .parse::<VdeskId>()
                    .map_err(|_| String::from("Ebadarg: invalid id"))?;
                match self.slots.get(&id) {
                    Some(VdeskSlot {
                        backend: SlotBackend::Remote { target_endpoint, .. },
                        ..
                    }) => Ok(Some(VdeskEffect::SpawnRemoteMount {
                        slot_id: id,
                        endpoint: target_endpoint.clone(),
                        work_area: self.work_area(),
                    })),
                    _ => Err("Ebadarg: slot is not a remote rio desktop".into()),
                }
            }
            "unmount" => {
                let id = parts
                    .next()
                    .ok_or("Ebadarg: unmount requires <id>")?
                    .parse::<VdeskId>()
                    .map_err(|_| String::from("Ebadarg: invalid id"))?;
                if !matches!(
                    self.slots.get(&id),
                    Some(VdeskSlot { backend: SlotBackend::Remote { .. }, .. })
                ) {
                    return Err("Ebadarg: slot is not a remote desktop".into());
                }
                self.remove_slot_and_refocus(id)?;
                Ok(Some(VdeskEffect::TeardownRemote { slot_id: id }))
            }
            "close" => {
                let id = parts
                    .next()
                    .ok_or("Ebadarg: close requires <id>")?
                    .parse::<VdeskId>()
                    .map_err(|_| String::from("Ebadarg: invalid id"))?;
                let local_count = self
                    .slots
                    .values()
                    .filter(|s| matches!(s.backend, SlotBackend::Local { .. }))
                    .count();
                if matches!(
                    self.slots.get(&id),
                    Some(VdeskSlot { backend: SlotBackend::Local { .. }, .. })
                ) && local_count <= 1
                {
                    return Err("Eperm: cannot close the last local virtual desktop".into());
                }
                let orphans = match self.slots.get(&id) {
                    Some(VdeskSlot { backend: SlotBackend::Local { z_order, .. }, .. }) => {
                        Some(z_order.clone())
                    }
                    Some(VdeskSlot { backend: SlotBackend::Remote { .. }, .. }) => None,
                    None => return Err("Ebadarg: unknown slot id".into()),
                };
                self.remove_slot_and_refocus(id)?;
                match orphans {
                    Some(windows) => {
                        if let Some(VdeskSlot {
                            backend: SlotBackend::Local { z_order, .. }, ..
                        }) = self.slots.get_mut(&self.active_slot)
                        {
                            for window in windows {
                                if !z_order.contains(&window) {
                                    z_order.push(window);
                                }
                            }
                        }
                        Ok(None)
                    }
                    None => Ok(Some(VdeskEffect::TeardownRemote { slot_id: id })),
                }
            }
            "rename" => {
                let id = parts
                    .next()
                    .ok_or("Ebadarg: rename requires <id> <label>")?
                    .parse::<VdeskId>()
                    .map_err(|_| String::from("Ebadarg: invalid id"))?;
                let raw = parts.next().ok_or("Ebadarg: missing new label")?;
                let slot = self.slots.get_mut(&id).ok_or("Ebadarg: unknown slot id")?;
                slot.label = sanitize_label(raw, id);
                self.bump_version();
                Ok(None)
            }
            "swap" => {
                let rest = parts.next().ok_or("Ebadarg: swap requires <id_a> <id_b>")?;
                let first =
                    rest.parse::<VdeskId>().map_err(|_| String::from("Ebadarg: invalid id_a"))?;
                let second = parts
                    .next()
                    .ok_or("Ebadarg: swap requires <id_b>")?
                    .trim()
                    .parse::<VdeskId>()
                    .map_err(|_| String::from("Ebadarg: invalid id_b"))?;
                let a = self
                    .visual_order
                    .iter()
                    .position(|&x| x == first)
                    .ok_or("Ebadarg: id_a not found")?;
                let b = self
                    .visual_order
                    .iter()
                    .position(|&x| x == second)
                    .ok_or("Ebadarg: id_b not found")?;
                self.visual_order.swap(a, b);
                self.bump_version();
                Ok(None)
            }
            _ => Err("Ebadarg: unrecognized /dev/wsys/vdesk command".into()),
        }
    }

    fn adjacent_slot(&self, delta: isize) -> VdeskId {
        if self.visual_order.is_empty() {
            return 1;
        }
        let current =
            self.visual_order.iter().position(|&id| id == self.active_slot).unwrap_or(0) as isize;
        let len = self.visual_order.len() as isize;
        let next = (current + delta).rem_euclid(len) as usize;
        self.visual_order[next]
    }

    fn remove_slot_and_refocus(&mut self, id: VdeskId) -> Result<(), String> {
        let position =
            self.visual_order.iter().position(|&x| x == id).ok_or("Ebadarg: unknown slot id")?;
        self.visual_order.remove(position);
        self.slots.remove(&id);
        if self.active_slot == id {
            let fallback =
                position.saturating_sub(1).min(self.visual_order.len().saturating_sub(1));
            self.active_slot = self.visual_order.get(fallback).copied().unwrap_or(1);
        }
        self.bump_version();
        Ok(())
    }
}

fn sanitize_label(raw: &str, fallback_id: u32) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| if c.is_whitespace() { '-' } else { c })
        .take(32)
        .collect();
    if cleaned.is_empty() { format!("ws-{fallback_id}") } else { cleaned }
}

impl WindowManager {
    /// Execute a `/dev/wsys/vdesk` script and keep each window's recorded
    /// slot in step with the registry.
    pub fn execute_vdesk_script(&mut self, script: &str) -> Result<Vec<VdeskEffect>, String> {
        let effects = self.vdesk.execute_control_script(script)?;
        let ids: Vec<WinId> = self.windows().keys().copied().collect();
        for id in ids {
            let slot = self.windows().get(&id).map(|w| w.vdesk_id).unwrap_or(1);
            if !self.vdesk.has_slot(slot) {
                let target = self.vdesk.attach_new_window(id);
                if let Some(window) = self.window_mut(id) {
                    window.vdesk_id = target;
                    window.dirty = true;
                }
            }
        }
        self.refresh_focused();
        Ok(effects)
    }
}
