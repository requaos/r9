use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};
use std::rc::Rc;

use r9_desktop_config::{
    DesktopFile, LaunchMeta, MAX_FILE_BYTES, Preset, RawDesktopSettings, encode, validate,
};
use rio::config::{
    CfgRoot, ConfigFs, ConfigWatcher, GenId, Invocation, LoadError, OfferOutcome, PinOrigin,
    PointerError, Selection, SnapshotSource, UnitPolicy, parse_args, parse_pointer, read_bounded,
    select,
};

const ROOT: &str = "/cfg/r9";

#[derive(Default)]
struct MemFs {
    files: RefCell<BTreeMap<String, Vec<u8>>>,
    dirs: RefCell<BTreeSet<String>>,
    huge: RefCell<BTreeMap<String, u64>>,
    served: Rc<Cell<u64>>,
}

struct Counting<R> {
    inner: R,
    served: Rc<Cell<u64>>,
}

impl<R: Read> Read for Counting<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.served.set(self.served.get() + n as u64);
        Ok(n)
    }
}

impl MemFs {
    fn put(&self, path: &str, bytes: &[u8]) {
        let mut dir = path;
        while let Some((parent, _)) = dir.rsplit_once('/') {
            if parent.is_empty() {
                break;
            }
            self.dirs.borrow_mut().insert(parent.to_string());
            dir = parent;
        }
        self.files.borrow_mut().insert(path.to_string(), bytes.to_vec());
    }

    fn remove(&self, path: &str) {
        self.files.borrow_mut().remove(path);
    }

    fn current(&self, text: &str) {
        self.put(&format!("{ROOT}/current"), text.as_bytes());
    }

    fn generation(&self, n: u32, cfg: Option<&[u8]>, declares_rio: bool) {
        let dir = format!("{ROOT}/generations/gen-{n:04}");
        let unit = if declares_rio {
            "UNIT id=rio kind=daemon hash=00 bin=/bin/rio args=-c\n"
        } else {
            ""
        };
        self.put(
            &format!("{dir}/service.manifest"),
            format!("# version=1 gen={n}\n{unit}").as_bytes(),
        );
        if let Some(cfg) = cfg {
            self.put(&format!("{dir}/svc/desktop.cfg"), cfg);
        }
    }
}

impl ConfigFs for MemFs {
    fn open(&self, path: &str) -> io::Result<Box<dyn Read + '_>> {
        if let Some(size) = self.huge.borrow().get(path) {
            let zeros = io::repeat(b'a').take(*size);
            return Ok(Box::new(Counting { inner: zeros, served: self.served.clone() }));
        }
        match self.files.borrow().get(path) {
            Some(bytes) => Ok(Box::new(Counting {
                inner: io::Cursor::new(bytes.clone()),
                served: self.served.clone(),
            })),
            None => Err(io::Error::from(io::ErrorKind::NotFound)),
        }
    }

    fn exists(&self, path: &str) -> bool {
        self.files.borrow().contains_key(path) || self.dirs.borrow().contains(path)
    }
}

fn cfg(preset: &str, border: i64) -> Vec<u8> {
    let raw = RawDesktopSettings {
        theme_preset: preset.into(),
        theme_border_width: border,
        ..RawDesktopSettings::default()
    };
    let settings = validate(&raw).expect("valid settings");
    let launch = LaunchMeta {
        vdbar: true,
        workspaces: 4,
        autolaunch: vec!["acme".into()],
        startup_windows: vec![],
    };
    encode(&DesktopFile { launch, settings, legacy: false }).expect("encodable")
}

fn gen_cfg(n: u32) -> String {
    format!("{ROOT}/generations/gen-{n:04}/svc/desktop.cfg")
}

fn root() -> CfgRoot {
    CfgRoot::new(ROOT)
}

fn start(fs: &MemFs, selection: Selection) -> ConfigWatcher {
    ConfigWatcher::start(fs, root(), selection, 0, |_| ()).0
}

fn border(w: &ConfigWatcher) -> u32 {
    w.active().resolved.border_width
}

// Polls, prepares and offers the result; returns the outcome when a request was issued.
fn cycle(w: &mut ConfigWatcher, fs: &MemFs, now: u64) -> Option<OfferOutcome> {
    let request = w.poll(fs, now)?;
    Some(w.offer(request.prepare(fs, |_| ())))
}

#[test]
fn arguments_keep_existing_modes_and_accept_config() {
    let parse = |a: &[&str]| parse_args(a);
    assert_eq!(parse(&[]), Ok(Invocation::Desktop { config: None }));
    assert_eq!(
        parse(&["-c", "/x/desktop.cfg"]),
        Ok(Invocation::Desktop { config: Some("/x/desktop.cfg".into()) })
    );
    assert_eq!(parse(&["--stdio"]), Ok(Invocation::Stdio));
    assert_eq!(
        parse(&["--win-shell", "/srv/rio.1.2"]),
        Ok(Invocation::WinShell("/srv/rio.1.2".into()))
    );
    assert_eq!(parse(&["--version"]), Ok(Invocation::Version));
    assert_eq!(parse(&["-c", "/x", "--version"]), Ok(Invocation::Version));
    assert_eq!(parse(&["-h"]), Ok(Invocation::Help));
    assert_eq!(parse(&["--stdio", "--help"]), Ok(Invocation::Help));
    assert!(parse(&["-c"]).is_err());
    assert!(parse(&["-c", "/a", "-c", "/b"]).is_err());
    assert!(parse(&["--stdio", "-c", "/a"]).is_err());
    assert!(parse(&["--bogus"]).is_err());
}

#[test]
fn pointer_parsing_is_strict_and_canonical() {
    let ok = |s: &str, n: u32| assert_eq!(parse_pointer(s.as_bytes()), Ok(GenId(n)), "{s:?}");
    let bad = |s: &str| assert!(parse_pointer(s.as_bytes()).is_err(), "{s:?} accepted");
    ok("gen-0001\n", 1);
    ok("gen-0001", 1);
    ok("gen-0000\n", 0);
    ok("gen-9999\n", 9999);
    ok("gen-12345\n", 12345);
    ok("gen-4294967295\n", u32::MAX);
    assert_eq!(parse_pointer(b"gen-1\n"), Err(PointerError::Malformed));
    assert_eq!(parse_pointer(b"gen-00001\n"), Err(PointerError::NotCanonical));
    assert_eq!(parse_pointer(b"gen-012345\n"), Err(PointerError::NotCanonical));
    assert_eq!(parse_pointer(b"gen-4294967296\n"), Err(PointerError::OutOfRange));
    assert_eq!(parse_pointer(b"gen-9999999999\n"), Err(PointerError::OutOfRange));
    for s in [
        "",
        "\n",
        "gen-\n",
        "gen-12345678901\n",
        " gen-0001\n",
        "gen-0001 \n",
        "gen-0001\n\n",
        "gen-0001\r\n",
        "gen-0001\nx",
        "gen-0001x",
        "GEN-0001",
        "gen-+001",
        "gen--001",
        "gen-0x01",
        "gen-٠٠٠١",
        "/cfg/r9/generations/gen-0001",
        "generations/gen-0001",
        "../gen-0001",
        "gen-0001/../../etc",
        "gen-0001\0",
    ] {
        bad(s);
    }
}

#[test]
fn precedence_cli_over_env_over_current_over_classic() {
    let fs = MemFs::default();
    fs.put("/home/cli.cfg", &cfg("light", 1));
    fs.put("/home/env.cfg", &cfg("dark", 2));
    fs.generation(3, Some(&cfg("dark", 3)), true);
    fs.current("gen-0003\n");

    let pinned = |path: &str, origin| Selection::Pinned { path: path.into(), origin };
    assert_eq!(
        select(Some("/home/cli.cfg"), Some("/home/env.cfg"), &fs, &root()),
        pinned("/home/cli.cfg", PinOrigin::Cli)
    );
    assert_eq!(
        select(None, Some("/home/env.cfg"), &fs, &root()),
        pinned("/home/env.cfg", PinOrigin::Env)
    );
    assert_eq!(select(None, Some(""), &fs, &root()), Selection::FollowCurrent);
    assert_eq!(select(None, None, &fs, &root()), Selection::FollowCurrent);

    assert_eq!(
        border(&start(&fs, select(Some("/home/cli.cfg"), Some("/home/env.cfg"), &fs, &root()))),
        1
    );
    assert_eq!(border(&start(&fs, select(None, Some("/home/env.cfg"), &fs, &root()))), 2);
    let followed = start(&fs, select(None, None, &fs, &root()));
    assert_eq!(border(&followed), 3);
    assert_eq!(followed.active().source, SnapshotSource::Generation(GenId(3)));

    fs.remove(&format!("{ROOT}/current"));
    let mut classic = start(&fs, Selection::FollowCurrent);
    assert_eq!(classic.active().source, SnapshotSource::Builtin);
    assert_eq!(border(&classic), 4);
    assert!(classic.take_diagnostics().is_empty(), "missing default must be quiet");
}

#[test]
fn bad_explicit_sources_never_mix_with_current() {
    let fs = MemFs::default();
    fs.generation(3, Some(&cfg("dark", 3)), true);
    fs.current("gen-0003\n");
    for path in ["/home/missing.cfg", "relative.cfg", "/home/../etc/x", ""] {
        let selection = select(Some(path), None, &fs, &root());
        let mut w = start(&fs, selection);
        assert_eq!(w.active().source, SnapshotSource::Builtin, "{path}");
        assert_eq!(border(&w), 4);
        assert_eq!(w.take_diagnostics().len(), 1, "{path}");
    }
    let mut w =
        start(&fs, Selection::Pinned { path: "/home/missing.cfg".into(), origin: PinOrigin::Env });
    assert_eq!(w.active().source, SnapshotSource::Builtin);
    assert_eq!(w.take_diagnostics().len(), 1);
}

#[test]
fn corrupt_unknown_version_and_invalid_pointer_start_classic_with_one_report() {
    let fs = MemFs::default();
    fs.put("/home/bad.cfg", b"version=2\nvdbar=true\n");
    let mut w =
        start(&fs, Selection::Pinned { path: "/home/bad.cfg".into(), origin: PinOrigin::Cli });
    assert_eq!(w.active().source, SnapshotSource::Builtin);
    let diags = w.take_diagnostics();
    assert_eq!(diags.len(), 1);
    assert!(diags[0].contains("/home/bad.cfg"), "{diags:?}");

    fs.current("gen-1\n");
    let mut w = start(&fs, Selection::FollowCurrent);
    assert_eq!(w.active().source, SnapshotSource::Builtin);
    assert_eq!(w.take_diagnostics().len(), 1);
    for t in 1..5 {
        assert!(w.poll(&fs, t * 1000).is_none(), "unchanged invalid pointer re-requested");
    }
    assert!(w.take_diagnostics().is_empty());
}

#[test]
fn legacy_headerless_file_gives_classic_customization_with_launch_metadata() {
    let fs = MemFs::default();
    fs.generation(1, Some(b"vdbar=false\nworkspaces=2\nautolaunch=acme\nautolaunch=stats\n"), true);
    fs.current("gen-0001\n");
    let mut w = start(&fs, Selection::FollowCurrent);
    assert!(w.take_diagnostics().is_empty());
    let snap = w.active();
    assert!(snap.legacy);
    assert_eq!(snap.resolved, r9_desktop_config::ResolvedDesktop::default());
    let launch = snap.launch.as_ref().expect("launch metadata");
    assert!(!launch.vdbar);
    assert_eq!(launch.workspaces, 2);
    assert_eq!(launch.autolaunch, ["acme", "stats"]);
}

#[test]
fn oversize_file_rejected_without_reading_it_all() {
    let fs = MemFs::default();
    fs.huge.borrow_mut().insert("/home/huge.cfg".into(), 1 << 30);
    assert_eq!(
        read_bounded(&fs, "/home/huge.cfg", MAX_FILE_BYTES).map(|_| ()),
        Err(rio::config::ReadFailure::TooLarge)
    );
    assert!(fs.served.get() <= MAX_FILE_BYTES as u64 + 1, "read {} bytes", fs.served.get());

    fs.served.set(0);
    let mut exact = cfg("dark", 2);
    exact.resize(MAX_FILE_BYTES + 1, b'\n');
    fs.put("/home/plus1.cfg", &exact);
    let mut w =
        start(&fs, Selection::Pinned { path: "/home/plus1.cfg".into(), origin: PinOrigin::Cli });
    assert_eq!(w.active().source, SnapshotSource::Builtin);
    assert_eq!(w.take_diagnostics().len(), 1);
    assert!(fs.served.get() <= MAX_FILE_BYTES as u64 + 1);

    fs.huge.borrow_mut().insert(format!("{ROOT}/current"), 1 << 30);
    fs.served.set(0);
    let w = start(&fs, Selection::FollowCurrent);
    assert_eq!(w.active().source, SnapshotSource::Builtin);
    assert!(fs.served.get() <= 64, "pointer read {} bytes", fs.served.get());
}

#[test]
fn generated_c_path_matching_current_follows_promotions() {
    let fs = MemFs::default();
    fs.generation(1, Some(&cfg("dark", 1)), true);
    fs.generation(2, Some(&cfg("dark", 2)), true);
    fs.generation(3, Some(&cfg("dark", 3)), true);
    fs.current("gen-0002\n");

    assert_eq!(select(Some(&gen_cfg(2)), None, &fs, &root()), Selection::FollowCurrent);
    let stale = select(Some(&gen_cfg(1)), None, &fs, &root());
    assert_eq!(stale, Selection::Pinned { path: gen_cfg(1), origin: PinOrigin::Cli });

    let mut follow = start(&fs, select(Some(&gen_cfg(2)), None, &fs, &root()));
    let mut pinned = start(&fs, stale);
    assert_eq!((border(&follow), border(&pinned)), (2, 1));

    fs.current("gen-0003\n");
    assert_eq!(cycle(&mut follow, &fs, 1000), Some(OfferOutcome::Staged));
    assert!(follow.try_activate(true, false).is_some());
    assert_eq!(border(&follow), 3);

    assert!(pinned.next_deadline().is_none());
    assert!(cycle(&mut pinned, &fs, 1000).is_none());
    assert_eq!(border(&pinned), 1);
}

#[test]
fn poll_runs_once_per_second_and_skips_unchanged_ids() {
    let fs = MemFs::default();
    fs.generation(1, Some(&cfg("dark", 1)), true);
    fs.generation(2, Some(&cfg("dark", 2)), true);
    fs.current("gen-0001\n");
    let mut w = start(&fs, Selection::FollowCurrent);
    assert_eq!(w.next_deadline(), Some(1000));
    fs.current("gen-0002\n");
    assert!(w.poll(&fs, 999).is_none());
    let reads = fs.served.get();
    assert!(w.poll(&fs, 999).is_none());
    assert_eq!(fs.served.get(), reads, "polled before the deadline");
    let request = w.poll(&fs, 1000).expect("changed pointer");
    assert_eq!(w.next_deadline(), Some(2000));
    assert!(w.poll(&fs, 1500).is_none());
    assert!(w.poll(&fs, 2000).is_none(), "same id requested twice");
    assert_eq!(w.offer(request.prepare(&fs, |_| ())), OfferOutcome::Staged);
    assert!(w.try_activate(true, false).is_some());
    assert_eq!(border(&w), 2);
    assert!(w.poll(&fs, 50_000).is_none());
    assert_eq!(w.next_deadline(), Some(51_000));
}

#[test]
fn corrupt_reload_keeps_last_good_and_reports_once() {
    let fs = MemFs::default();
    fs.generation(1, Some(&cfg("dark", 7)), true);
    fs.generation(2, Some(b"version=1\nvdbar=maybe\n"), true);
    fs.current("gen-0001\n");
    let mut w = start(&fs, Selection::FollowCurrent);
    assert_eq!(border(&w), 7);

    fs.current("gen-0002\n");
    assert!(matches!(
        cycle(&mut w, &fs, 1000),
        Some(OfferOutcome::Rejected(LoadError::Codec { .. }))
    ));
    assert!(w.try_activate(true, false).is_none());
    assert_eq!(border(&w), 7);
    assert_eq!(w.active().source, SnapshotSource::Generation(GenId(1)));
    let diags = w.take_diagnostics();
    assert_eq!(diags.len(), 1);
    assert!(diags[0].contains("gen-0002"), "{diags:?}");

    for t in 2..10 {
        assert!(cycle(&mut w, &fs, t * 1000).is_none());
    }
    let retry = w.request_reload(&fs);
    assert!(retry.explicit);
    assert!(matches!(w.offer(retry.prepare(&fs, |_| ())), OfferOutcome::Rejected(_)));
    assert!(w.take_diagnostics().is_empty(), "same generation reported twice");
    assert_eq!(border(&w), 7);

    fs.generation(2, Some(&cfg("light", 9)), true);
    let retry = w.request_reload(&fs);
    assert_eq!(w.offer(retry.prepare(&fs, |_| ())), OfferOutcome::Staged);
    let activation = w.try_activate(true, false).expect("fixed config activates");
    assert!(activation.retry_assets);
    assert_eq!(border(&w), 9);
}

#[test]
fn missing_desktop_file_follows_manifest_policy() {
    let fs = MemFs::default();
    fs.generation(1, Some(&cfg("dark", 5)), true);
    fs.generation(2, None, false);
    fs.generation(3, None, true);
    fs.current("gen-0001\n");
    let mut w = start(&fs, Selection::FollowCurrent);

    fs.current("gen-0002\n");
    assert_eq!(cycle(&mut w, &fs, 1000), Some(OfferOutcome::Staged));
    w.try_activate(true, false).expect("classic for a generation without a desktop unit");
    assert_eq!(w.active().source, SnapshotSource::Generation(GenId(2)));
    assert_eq!(border(&w), 4);
    assert!(w.active().launch.is_none());

    fs.current("gen-0003\n");
    assert_eq!(
        cycle(&mut w, &fs, 2000),
        Some(OfferOutcome::Rejected(LoadError::MissingUnitFile(GenId(3))))
    );
    assert_eq!(w.active().source, SnapshotSource::Generation(GenId(2)));

    fs.current("gen-0042\n");
    assert_eq!(
        cycle(&mut w, &fs, 3000),
        Some(OfferOutcome::Rejected(LoadError::MissingGeneration(GenId(42))))
    );
    assert_eq!(w.take_diagnostics().len(), 2);

    fs.current("gen-0002\n");
    let strict = ConfigWatcher::<()>::start(
        &fs,
        root().with_unit_policy(UnitPolicy::Required),
        Selection::FollowCurrent,
        0,
        |_| (),
    )
    .0;
    assert_eq!(strict.active().source, SnapshotSource::Builtin);
    fs.current("gen-0003\n");
    let lenient = ConfigWatcher::<()>::start(
        &fs,
        root().with_unit_policy(UnitPolicy::Optional),
        Selection::FollowCurrent,
        0,
        |_| (),
    )
    .0;
    assert_eq!(lenient.active().source, SnapshotSource::Generation(GenId(3)));
}

#[test]
fn stale_tokens_are_rejected() {
    let fs = MemFs::default();
    fs.generation(1, Some(&cfg("dark", 1)), true);
    fs.generation(2, Some(&cfg("dark", 2)), true);
    fs.generation(3, Some(&cfg("dark", 3)), true);
    fs.current("gen-0001\n");
    let mut w = start(&fs, Selection::FollowCurrent);

    fs.current("gen-0002\n");
    let older = w.poll(&fs, 1000).unwrap();
    fs.current("gen-0003\n");
    let newer = w.poll(&fs, 2000).unwrap();
    assert!(newer.token > older.token);
    let older_result = older.prepare(&fs, |_| ());
    let newer_result = newer.prepare(&fs, |_| ());
    assert_eq!(w.offer(newer_result), OfferOutcome::Staged);
    assert_eq!(w.offer(older_result), OfferOutcome::Stale);
    w.try_activate(true, false).unwrap();
    assert_eq!(border(&w), 3);

    fs.current("gen-0001\n");
    let staged = w.poll(&fs, 3000).unwrap();
    assert_eq!(w.offer(staged.prepare(&fs, |_| ())), OfferOutcome::Staged);
    let _superseding = w.request_reload(&fs);
    assert!(w.try_activate(true, false).is_none(), "staged snapshot outlived a newer request");
    assert_eq!(border(&w), 3);
    assert!(w.stats().stale >= 2);
}

#[test]
fn activation_defers_until_pointer_neutral_and_no_modal_gesture() {
    let fs = MemFs::default();
    fs.generation(1, Some(&cfg("dark", 1)), true);
    fs.generation(2, Some(&cfg("light", 2)), true);
    fs.current("gen-0001\n");
    let mut w = start(&fs, Selection::FollowCurrent);
    fs.current("gen-0002\n");
    assert_eq!(cycle(&mut w, &fs, 1000), Some(OfferOutcome::Staged));

    assert!(w.try_activate(false, false).is_none());
    assert!(w.try_activate(true, true).is_none());
    assert!(w.try_activate(false, true).is_none());
    assert!(w.has_pending());
    assert_eq!(border(&w), 1);
    assert_eq!(w.stats().deferrals, 3);
    assert!(w.poll(&fs, 2000).is_none(), "deferral blocks nothing else");

    let activation = w.try_activate(true, false).expect("neutral commits");
    assert!(activation.style_changed);
    assert!(!activation.retry_assets);
    assert!(!w.has_pending());
    assert_eq!(border(&w), 2);
    assert!(w.try_activate(true, false).is_none());
}

#[test]
fn rollback_restores_previous_settings() {
    let fs = MemFs::default();
    fs.generation(1, Some(&cfg("dark", 1)), true);
    fs.generation(2, Some(&cfg("light", 2)), true);
    fs.current("gen-0001\n");
    let mut w = start(&fs, Selection::FollowCurrent);
    let first = w.active().clone();

    fs.current("gen-0002\n");
    cycle(&mut w, &fs, 1000);
    w.try_activate(true, false).unwrap();
    assert_eq!(w.active().resolved.palette, r9_desktop_config::Palette::preset(Preset::Light));

    fs.current("gen-0001\n");
    assert_eq!(cycle(&mut w, &fs, 2000), Some(OfferOutcome::Staged));
    w.try_activate(true, false).unwrap();
    assert_eq!(*w.active(), first);
}

#[test]
fn pinned_file_rereads_only_on_explicit_reload() {
    let fs = MemFs::default();
    fs.put("/home/my.cfg", &cfg("dark", 2));
    fs.generation(1, Some(&cfg("light", 8)), true);
    fs.current("gen-0001\n");
    let mut w =
        start(&fs, Selection::Pinned { path: "/home/my.cfg".into(), origin: PinOrigin::Env });
    assert_eq!(border(&w), 2);
    fs.put("/home/my.cfg", &cfg("dark", 6));
    assert!(w.poll(&fs, 10_000).is_none());
    let request = w.request_reload(&fs);
    assert_eq!(w.offer(request.prepare(&fs, |_| ())), OfferOutcome::Staged);
    w.try_activate(true, false).unwrap();
    assert_eq!(border(&w), 6);
    assert_eq!(w.active().source, SnapshotSource::Pinned("/home/my.cfg".into()));

    fs.remove("/home/my.cfg");
    let request = w.request_reload(&fs);
    assert!(matches!(w.offer(request.prepare(&fs, |_| ())), OfferOutcome::Rejected(_)));
    assert_eq!(border(&w), 6);
}

#[test]
fn unchanged_poll_result_is_not_staged_but_explicit_reload_is() {
    let fs = MemFs::default();
    let same = cfg("dark", 2);
    fs.generation(1, Some(&same), true);
    fs.current("gen-0001\n");
    let mut w = start(&fs, Selection::FollowCurrent);
    fs.current("garbage");
    assert!(matches!(cycle(&mut w, &fs, 1000), Some(OfferOutcome::Rejected(_))));
    fs.current("gen-0001\n");
    assert_eq!(cycle(&mut w, &fs, 2000), Some(OfferOutcome::Unchanged));
    let request = w.request_reload(&fs);
    assert_eq!(w.offer(request.prepare(&fs, |_| ())), OfferOutcome::Staged);
    let activation = w.try_activate(true, false).unwrap();
    assert!(activation.retry_assets);
    assert!(!activation.style_changed);
}

#[test]
fn asset_hook_runs_during_preparation_and_reaches_activation() {
    let fs = MemFs::default();
    fs.generation(1, Some(&cfg("dark", 1)), true);
    fs.generation(2, Some(&cfg("light", 2)), true);
    fs.current("gen-0001\n");
    let (mut w, initial) = ConfigWatcher::start(&fs, root(), Selection::FollowCurrent, 0, |s| {
        s.resolved.border_width * 10
    });
    assert_eq!(initial, 10);
    fs.current("gen-0002\n");
    let request = w.poll(&fs, 1000).unwrap();
    assert_eq!(
        w.offer(request.prepare(&fs, |s| s.resolved.border_width * 10)),
        OfferOutcome::Staged
    );
    assert_eq!(w.try_activate(true, false).unwrap().assets, 20);

    fs.current("bogus");
    let (_, fallback) = ConfigWatcher::start(&fs, root(), Selection::FollowCurrent, 0, |s| {
        s.resolved.border_width * 10
    });
    assert_eq!(fallback, 40, "hook prepares classic assets after a startup failure");
}

#[test]
fn launch_metadata_is_exposed_but_reload_reports_no_replay() {
    let fs = MemFs::default();
    fs.generation(1, Some(&cfg("dark", 1)), true);
    fs.generation(2, Some(b"vdbar=true\nworkspaces=9\nautolaunch=sam\n"), true);
    fs.current("gen-0001\n");
    let mut w = start(&fs, Selection::FollowCurrent);
    assert_eq!(w.active().launch.as_ref().unwrap().autolaunch, ["acme"]);
    fs.current("gen-0002\n");
    cycle(&mut w, &fs, 1000);
    let activation = w.try_activate(true, false).unwrap();
    assert!(activation.launch_changed);
    assert_eq!(w.active().launch.as_ref().unwrap().autolaunch, ["sam"]);
}

#[test]
fn thousand_reloads_keep_state_bounded() {
    let fs = MemFs::default();
    fs.generation(1, Some(&cfg("dark", 1)), true);
    fs.generation(2, Some(&cfg("light", 2)), true);
    for n in 3..1003 {
        fs.generation(n, Some(format!("version=1\nbroken{n}\n").as_bytes()), true);
    }
    fs.current("gen-0001\n");
    let mut w = start(&fs, Selection::FollowCurrent);
    let mut now = 0;
    for i in 0..1000u32 {
        now += 1000;
        let target = match i % 4 {
            0 => 2,
            1 => 3 + i,
            2 => 1,
            _ => 3 + (i % 7),
        };
        fs.current(&format!("gen-{target:04}\n"));
        let _ = cycle(&mut w, &fs, now);
        if i % 3 == 0 {
            let r = w.request_reload(&fs);
            let _ = w.offer(r.prepare(&fs, |_| ()));
        }
        let _ = w.try_activate(i % 5 != 0, false);
        let stats = w.stats();
        assert!(stats.remembered_reports <= 32, "{stats:?}");
        assert!(stats.queued_diagnostics <= 32, "{stats:?}");
    }
    assert!(w.stats().requests >= 1000);
    assert!(w.stats().activations > 0);
}

#[test]
fn polling_and_reload_requests_do_no_io_on_the_event_loop() {
    use rio::config::ReloadStep;
    let fs = MemFs::default();
    fs.generation(1, Some(&cfg("dark", 2)), true);
    fs.current("gen-0001\n");
    let mut w = start(&fs, Selection::FollowCurrent);
    fs.generation(2, Some(&cfg("light", 5)), true);
    fs.current("gen-0002\n");

    // The loop side takes no filesystem; only the worker reads `current`.
    assert!(w.poll_probe(999).is_none());
    let probe = w.poll_probe(1000).expect("due");
    assert_eq!(w.next_deadline(), None, "no busy wait while a probe is outstanding");
    assert!(w.poll_probe(5000).is_none(), "one probe at a time");
    let before = fs.served.get();
    let reading = probe.read(&fs);
    assert!(fs.served.get() > before);
    let request = w.observe(reading).expect("changed pointer");
    assert_eq!(w.next_deadline(), Some(2000));
    assert_eq!(w.offer(request.prepare(&fs, |_| ())), OfferOutcome::Staged);
    w.try_activate(true, false).unwrap();
    assert_eq!(border(&w), 5);

    // Unchanged pointer: the reading is absorbed without a request.
    let probe = w.poll_probe(2000).unwrap();
    assert!(w.observe(probe.read(&fs)).is_none());

    // Explicit reload while following goes through a probe too and always loads.
    let ReloadStep::Probe(probe) = w.reload() else { panic!("following needs a probe") };
    let request = w.observe(probe.read(&fs)).expect("explicit always loads");
    assert!(request.explicit);

    // Pinned reload needs no pointer read at all.
    let fs2 = MemFs::default();
    fs2.put("/etc/desk.cfg", &cfg("dark", 1));
    let mut pinned =
        start(&fs2, Selection::Pinned { path: "/etc/desk.cfg".into(), origin: PinOrigin::Env });
    assert!(pinned.poll_probe(10_000).is_none());
    assert!(matches!(pinned.reload(), ReloadStep::Load(r) if r.explicit));
}
