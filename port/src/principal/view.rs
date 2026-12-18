//! Per-login rendezvous for rio. A view is scoped to the viewer's SID and a single generation.
use super::*;
use alloc::string::String;
use core::fmt::Write;

#[derive(Default)]
pub(super) struct Port {
    pub(super) owner: Option<u32>,
    name: Option<[u8; 32]>,
    ready: bool,
    events: Vec<u8>,
}

impl Port {
    pub(super) fn clear(&mut self) {
        self.name = None;
        self.ready = false;
        self.events.clear();
    }
}

fn mode(s: &Instance) -> &'static str {
    match (s.display, s.viewer) {
        (None, _) => "detached",
        (Some(_), None) => "local",
        (Some(DisplayMode::Window), _) => "window",
        (Some(DisplayMode::Fullscreen), _) => "fullscreen",
    }
}

pub(crate) fn read_view(buf: &mut [u8]) -> Result<u64> {
    let pid = caller()?;
    let node = LockNode::new();
    let mut table = TABLE.lock(&node);
    let login = table.active(pid)?;
    let i = table.find(pid).ok_or(ENOSESSION)?;
    let me = table.instances.get(i).ok_or(ENOSESSION)?;
    if me.view.owner != Some(pid) {
        return Err(ENOSESSION);
    }
    let mut out = String::new();
    let name = me.view.name.as_ref().map(|n| core::str::from_utf8(n).unwrap()).unwrap_or("-");
    writeln!(out, "self {} {} {name}", me.generation, mode(me)).unwrap();
    for (_, s) in table.instances.iter() {
        if s.viewer != Some(login.sid) || !s.visible_to(login) {
            continue;
        }
        if s.view.owner.is_none() {
            continue;
        }
        if out.len() + 128 > buf.len() {
            return Err("view buffer too small");
        }
        out.push_str("child ");
        for b in s.principal.sid.0 {
            write!(out, "{b:02x}").unwrap();
        }
        writeln!(
            out,
            " {} {} {}",
            s.generation,
            mode(s),
            if s.view.ready { "ready" } else { "pending" }
        )
        .unwrap();
    }
    if out.len() + me.view.events.len() > buf.len() {
        return Err("view buffer too small");
    }
    let n = out.len() + me.view.events.len();
    buf[..out.len()].copy_from_slice(out.as_bytes());
    buf[out.len()..n].copy_from_slice(&me.view.events);
    table.instances.get_mut(i).unwrap().view.events.clear();
    Ok(n as u64)
}

pub(crate) fn write_view(data: &[u8]) -> Result<()> {
    write_for(caller()?, data)
}

pub(crate) fn write_for(pid: u32, data: &[u8]) -> Result<()> {
    if data.len() > 160 || data.iter().any(|b| !matches!(b, 32..=126)) {
        return Err(EBADTEXT);
    }
    let line = core::str::from_utf8(data).map_err(|_| EBADTEXT)?;
    let node = LockNode::new();
    let mut table = TABLE.lock(&node);
    let login = table.active(pid)?;
    let i = table.find(pid).ok_or(ENOSESSION)?;
    let me = table.instances.get_mut(i).ok_or(ENOSESSION)?;
    if line == "serve" && me.view.owner.is_none() {
        me.view.owner = Some(pid);
        return Ok(());
    }
    if me.view.owner != Some(pid) {
        return Err(ENOSESSION);
    }
    if let Some(generation) = line.strip_prefix("ready ") {
        if me.view.name.is_none()
            || me.viewer.is_none()
            || generation.parse::<u64>() != Ok(me.generation)
        {
            return Err(ESTALE);
        }
        me.view.ready = true;
        return Ok(());
    }
    let mut parts = line.splitn(4, ' ');
    let action = parts.next().ok_or(EBADTEXT)?;
    let sid = parts.next().ok_or(EBADTEXT)?.parse::<SessionId>().map_err(|_| EBADTEXT)?;
    let generation = parts.next().ok_or(EBADTEXT)?.parse::<u64>().map_err(|_| EBADTEXT)?;
    let event = parts.next().ok_or(EBADTEXT)?;
    let (_, s) = table
        .instances
        .iter_mut()
        .find(|(_, s)| s.principal.sid == sid && s.visible_to(login))
        .ok_or(ENOSESSION)?;
    if s.viewer != Some(login.sid) || s.generation != generation || s.view.owner.is_none() {
        return Err(ESTALE);
    }
    if action == "offer" && s.view.name.is_none() && event.bytes().all(|c| c.is_ascii_hexdigit()) {
        s.view.name = Some(event.as_bytes().try_into().map_err(|_| EBADTEXT)?);
        return Ok(());
    }
    if action != "send"
        || !s.view.ready
        || !(event.starts_with("key ") || event.starts_with("mouse "))
    {
        return Err(EBADTEXT);
    }
    if s.view.events.len() + event.len() + 1 > 8192 {
        return Err("view input full");
    }
    s.view.events.extend_from_slice(event.as_bytes());
    s.view.events.push(b'\n');
    Ok(())
}
