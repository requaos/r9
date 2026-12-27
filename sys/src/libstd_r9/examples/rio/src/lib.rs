//! `rio` — the r9 window manager and `/dev/wsys` 9P2000 multiplexer.
//!
//! The window manager, its `wctl` language, the virtual desktop registry
//! and the synthetic filesystem are safe Rust over [`r9_9p`] and
//! [`r9_draw`]; nothing here calls into C or uses `unsafe`.

#![forbid(unsafe_code)]

pub mod config;
pub mod console_layout;
pub mod desktop;
pub mod effects;
pub mod frame_phases;
pub mod geometry;
pub mod gpui_compositor;
pub mod mousequeue;
pub mod ornament;
pub mod plumb;
pub mod pointer;
pub mod scroll;
pub mod shell_edit;
pub mod shellfont;
pub mod theme;
pub mod timing;
pub mod vdesk;
pub mod wallpaper;
pub mod wctl;
pub mod windev;
pub mod window;
pub mod wsys;

use std::io::{self, Read, Write};

use r9_desktop_config::ResolvedDesktop;

/// Where a window shell mounts its window's tree before binding it on `/dev`.
pub const WSYS_MOUNT: &str = "/mnt/wsys";

pub use gpui_compositor::{
    GPU_SURFACE_BG, GpuSurface, GpuiCompositor, GpuiDiagnostic, GpuiFrame, GpuiStyle,
    VDBAR_ACTIVE, VDBAR_BG, VDBAR_H, VDBAR_TAB, VdbarSlot,
};
pub use vdesk::{VdeskEffect, VdeskId, VdeskManager};
pub use wctl::{WctlOutcome, WctlVerb, parse_rect_flags, parse_wctl};
pub use window::{
    BORDER_PX, CONSOLE_CAPACITY, ConsoleRing, MIN_WIN_H, MIN_WIN_W, TITLEBAR_PX, WinId, Window,
    WindowManager,
};
pub use wsys::{
    CaptureTransport, Compositor, CompositorStats, WsysAux, WsysFile, WsysFs, WsysNode,
};

/// Serve `/dev/wsys` over the process's standard input and output.
///
/// This is the shape a `#|` file descriptor takes in a Plan 9 namespace;
/// on a host it makes the server drivable by any 9P client over a pipe.
pub fn serve_stdio(resolved: &ResolvedDesktop) -> io::Result<()> {
    let mut fs = WsysFs::with_style(1280, 800, resolved);
    let mut conn = Stdio;
    r9_9p::serve(&mut conn, &mut fs)
}

/// Load the selected configuration once (missing or bad sources give classic), logging to stderr.
pub fn load_resolved(selection: config::Selection) -> ResolvedDesktop {
    let (mut watcher, ()) =
        config::ConfigWatcher::start(&config::StdFs, config::CfgRoot::default(), selection, 0, |_| ());
    for line in watcher.take_diagnostics() {
        eprintln!("rio: {line}");
    }
    watcher.active().resolved.clone()
}

/// The standard streams as one duplex connection.
pub struct Stdio;

impl Read for Stdio {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        io::stdin().lock().read(buf)
    }
}

impl Write for Stdio {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        io::stdout().lock().write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        io::stdout().lock().flush()
    }
}
