//! Host tests for the live windowed GUI modes and their pure backends.

use guitools::viewers::{
    EtherStat, GpuStat, Metric, STATS_HISTORY_CAP, STATS_MENU, StatsFlags, StatsHistory, SwapStat,
    SysStat, WinWatch,
};

const SYSSTAT_1: &str = "\
          0         1000          500         2000          100            0           10          250           75            5
          1          800          300         1500           50            0            5          250           75            5
";

const SYSSTAT_2: &str = "\
          0         1100          600         2300          120            0           12          300           70            5
          1          850          350         1600           60            0            6          300           70            5
";

const SWAP_1: &str = "\
4096000 memory
4096 pagesize
100 kernel
300/900 user
40/200 swap
2048/8192 kernel malloc
0/0 kernel draw
zram: bytes=1024 arenas=2
pager: passes=10 out=100 in=50 incompressible=0 full=0 quarantine=0 epoch=1
tier2: used=0 cap=0 spills=0 faults=0 mac_errors=0 discards=0
evictor: dropped_text=1 dropped_data=2 pinned_skipped=3 evict_calls=4 reclaimed=5 free_failures=0
palloc.hash: entries=1 droppable=2 inserts=3 hits=4 misses=5 insert_failures=0
blocks free=6 reserve=7 promotions=8 demotions=9 block_out=10 block_in=11 no_block=0
";

const SWAP_2: &str = "\
4096000 memory
4096 pagesize
100 kernel
320/900 user
50/200 swap
2048/8192 kernel malloc
0/0 kernel draw
zram: bytes=2048 arenas=2
pager: passes=11 out=140 in=65 incompressible=0 full=0 quarantine=0 epoch=2
tier2: used=0 cap=0 spills=0 faults=0 mac_errors=0 discards=0
evictor: dropped_text=1 dropped_data=2 pinned_skipped=3 evict_calls=4 reclaimed=5 free_failures=0
palloc.hash: entries=1 droppable=2 inserts=3 hits=4 misses=5 insert_failures=0
blocks free=6 reserve=7 promotions=8 demotions=9 block_out=10 block_in=11 no_block=0
";

const ETHER_1: &str = "in: 100 packets, 1000 bytes\nout: 50 packets, 500 bytes\n";
const ETHER_2: &str = "in: 110 packets, 1200 bytes\nout: 55 packets, 600 bytes\n";

fn all_metrics_flags() -> StatsFlags {
    let mut flags = StatsFlags::default();
    for metric in Metric::ALL {
        flags.set(metric, true);
    }
    flags
}

#[test]
fn stats_parses_real_r9_devcons_sysstat_and_swap_deltas() {
    let sys1 = SysStat::parse(SYSSTAT_1).unwrap();
    let sys2 = SysStat::parse(SYSSTAT_2).unwrap();
    assert_eq!(sys1.cpus.len(), 2);
    assert_eq!(sys2.cpus.len(), 2);

    let delta = sys2.delta(&sys1);
    assert_eq!(delta.context_switches, 150);
    assert_eq!(delta.interrupts, 150);
    assert_eq!(delta.syscalls, 400);
    assert_eq!(delta.faults, 30);
    assert!((sys2.live_busy() - 0.30).abs() < 0.001);

    let swap1 = SwapStat::parse(SWAP_1).unwrap();
    let swap2 = SwapStat::parse(SWAP_2).unwrap();
    assert_eq!(swap1.used, 40);
    assert_eq!(swap1.total, 200);
    assert!((swap1.memory_fraction() - 0.4).abs() < 0.001);
    assert!((swap2.fraction() - 0.25).abs() < 0.001);
    assert_eq!(swap2.pager_delta(&swap1), 55);

    let ether1 = EtherStat::parse(ETHER_1).unwrap();
    let ether2 = EtherStat::parse(ETHER_2).unwrap();
    assert_eq!(ether1.in_packets, 100);
    assert_eq!(ether1.in_bytes, 1000);
    assert_eq!(ether2.packet_delta(&ether1), 15);
    assert_eq!(ether2.byte_delta(&ether1), 300);

    let mut history = StatsHistory::new(all_metrics_flags());
    history.observe(&sys1, &swap1, Some(&ether1), 1.0);
    let rates = history.observe(&sys2, &swap2, Some(&ether2), 1.0);
    assert_eq!(rates.syscall, 400.0);
    assert_eq!(rates.intr, 150.0);
    assert_eq!(rates.fault, 30.0);
    assert_eq!(rates.ctx, 150.0);
    assert_eq!(rates.swap, 55.0);
    assert_eq!(rates.ether, 15.0);
    assert!((rates.load - 0.30).abs() < 0.001);
    assert!((rates.mem - 0.42).abs() < 0.001);

    assert_eq!(history.latest(Metric::Syscall), Some(400.0));
    assert_eq!(history.latest(Metric::Intr), Some(150.0));
    assert_eq!(history.latest(Metric::Fault), Some(30.0));
    assert_eq!(history.latest(Metric::Ctx), Some(150.0));
    assert_eq!(history.latest(Metric::Swap), Some(55.0));
    assert_eq!(history.latest(Metric::Ether), Some(15.0));

    for (width, height) in [(240, 120), (640, 480), (800, 600), (1024, 768)] {
        let image = history.render(width, height);
        assert_eq!((image.width, image.height), (width, height));
        let rects = history.chart_rects(width, height);
        assert_eq!(rects.len(), Metric::ALL.len());
        for (_, (x, y, w, h)) in &rects {
            assert!(*x >= 0 && *y >= 0 && *w > 0 && *h > 0);
            assert!(*x + *w as i32 <= width as i32);
            assert!(*y + *h as i32 <= height as i32);
        }
        let colored = image
            .pixels
            .iter()
            .filter(|p| Metric::ALL.iter().any(|metric| p.rgb() == metric.color().rgb()))
            .count();
        assert!(colored > 0, "strip-chart fill missing at {width}x{height}");
    }

    let mut scroll = StatsHistory::new(all_metrics_flags());
    for sample in 0..(STATS_HISTORY_CAP + 25) {
        let mut sys = sys1.clone();
        for (index, cpu) in sys.cpus.iter_mut().enumerate() {
            cpu[3] = (sample as u64 + 1) * 10 * (index as u64 + 1);
        }
        scroll.observe(&sys, &swap1, None, 1.0);
    }
    assert_eq!(scroll.history(Metric::Syscall).len(), STATS_HISTORY_CAP);
    assert_eq!(scroll.latest(Metric::Syscall), Some(30.0));
    let narrow = scroll.render(200, 100);
    let wide = scroll.render(900, 500);
    assert_ne!(narrow.width, wide.width);
    assert_eq!(wide.width, 900);
}

#[test]
fn stats_flags_select_metrics_and_toggle_menu_updates_visible_graphs() {
    let args: Vec<String> = ["-l", "-c", "-S", "2", "-T", "5"].iter().map(|s| s.to_string()).collect();
    let flags = StatsFlags::parse_args(&args).unwrap();
    assert!(flags.enabled(Metric::Load));
    assert!(!flags.enabled(Metric::Mem));
    assert!(flags.enabled(Metric::Ctx));
    assert!(!flags.enabled(Metric::Ether));
    assert_eq_f32(flags.scale, 2.0);
    assert_eq!(flags.duration_secs, Some(5));
    assert_eq!(flags.visible(), vec![Metric::Load, Metric::Ctx]);

    let defaults = StatsFlags::parse_args(&[]).unwrap();
    assert_eq!(defaults.visible(), vec![Metric::Load, Metric::Mem]);
    let eight = StatsFlags::parse_args(&["-8".to_string()]).unwrap();
    assert_eq!(eight.visible(), vec![Metric::Load, Metric::Mem]);
    let combined = StatsFlags::parse_args(&["-es".to_string()]).unwrap();
    assert_eq!(combined.visible(), vec![Metric::Syscall, Metric::Ether]);
    let swap = StatsFlags::parse_args(&["-w".to_string()]).unwrap();
    assert_eq!(swap.visible(), vec![Metric::Swap]);
    let lmg = StatsFlags::parse_args(&["-lmg".to_string()]).unwrap();
    assert_eq!(lmg.visible(), vec![Metric::Load, Metric::Mem, Metric::Gpu]);
    assert!(StatsFlags::parse_args(&["-Z".to_string()]).is_err());

    assert_eq!(
        STATS_MENU,
        ["load", "mem", "gpu", "swap", "syscall", "intr", "fault", "ether", "exit"]
    );

    let sys1 = SysStat::parse(SYSSTAT_1).unwrap();
    let sys2 = SysStat::parse(SYSSTAT_2).unwrap();
    let swap1 = SwapStat::parse(SWAP_1).unwrap();
    let swap2 = SwapStat::parse(SWAP_2).unwrap();
    let gpu1 = GpuStat::parse("jobs 10 busy_ns 100000000 resets 0\n").unwrap();
    let gpu2 = GpuStat::parse("jobs 25 busy_ns 350000000 resets 0\n").unwrap();
    let mut history = StatsHistory::new(StatsFlags::parse_args(&[]).unwrap());
    history.observe_with_gpu(&sys1, &swap1, None, Some(&gpu1), 1.0);
    let rates = history.observe_with_gpu(&sys2, &swap2, None, Some(&gpu2), 1.0);
    assert_eq_f32(rates.gpu, 0.25);
    history.observe_with_gpu(&sys2, &swap2, None, Some(&gpu2), 1.0);

    // Wide strip lays meters out side-by-side horizontally.
    let strip = StatsHistory::new(lmg);
    let strip_rects = strip.chart_rects(936, 88);
    assert_eq!(strip_rects.len(), 3);
    assert!(strip_rects[0].1.0 < strip_rects[1].1.0 && strip_rects[1].1.0 < strip_rects[2].1.0);
    assert_eq!(strip_rects[0].1.1, strip_rects[1].1.1);

    let before = history.render(320, 200).wire_rgba();
    assert_eq!(history.visible(), vec![Metric::Load, Metric::Mem]);
    assert!(!history.apply_menu_item(1), "mem toggles off");
    assert_eq!(history.visible(), vec![Metric::Load]);
    let after_off = history.render(320, 200).wire_rgba();
    assert_ne!(before, after_off);
    assert!(!history.apply_menu_item(2), "gpu toggles on");
    assert_eq!(history.visible(), vec![Metric::Load, Metric::Gpu]);
    assert!(!history.apply_menu_item(2));
    assert_eq!(history.visible(), vec![Metric::Load]);
    assert!(!history.apply_menu_item(3), "swap toggles on");
    assert_eq!(history.visible(), vec![Metric::Load, Metric::Swap]);
    assert!(!history.apply_menu_item(3));
    assert_eq!(history.visible(), vec![Metric::Load]);
    assert!(!history.apply_menu_item(4));
    assert!(history.flags.enabled(Metric::Syscall));
    assert!(!history.apply_menu_item(0));
    assert!(!history.flags.enabled(Metric::Load));
    let mut exit_history = StatsHistory::new(all_metrics_flags());
    assert!(exit_history.apply_menu_item(8));
    assert_eq!(exit_history.visible().len(), Metric::ALL.len());

    // Per-core cpu0..cpuN meters appear dynamically in the right-click menu and toggle independently.
    let mut per_core = StatsHistory::new(StatsFlags::parse_args(&["-l".to_string()]).unwrap());
    per_core.observe_with_gpu(&sys1, &swap1, None, Some(&gpu1), 1.0);
    per_core.observe_with_gpu(&sys2, &swap2, None, Some(&gpu2), 1.0);
    assert_eq!(per_core.cpu_count(), 2);
    assert_eq!(
        per_core.menu_items(),
        vec!["load", "mem", "gpu", "swap", "syscall", "intr", "fault", "ether", "cpu0", "cpu1", "exit"]
    );
    assert!(per_core.visible_cpus().is_empty());
    let cpu0_idx = per_core.menu_items().iter().position(|s| s == "cpu0").unwrap();
    let cpu1_idx = per_core.menu_items().iter().position(|s| s == "cpu1").unwrap();
    let exit_idx = per_core.menu_items().iter().position(|s| s == "exit").unwrap();
    let before_cpu = per_core.render(320, 200).wire_rgba();
    assert!(!per_core.apply_dynamic_menu_item(cpu0_idx));
    assert_eq!(per_core.visible_cpus(), vec![0]);
    assert_ne!(before_cpu, per_core.render(320, 200).wire_rgba());
    assert!(!per_core.apply_dynamic_menu_item(cpu1_idx));
    assert_eq!(per_core.visible_cpus(), vec![0, 1]);
    assert!((per_core.latest_cpu(0).unwrap() - 0.30).abs() < 0.001);
    assert!(!per_core.apply_dynamic_menu_item(cpu0_idx));
    assert_eq!(per_core.visible_cpus(), vec![1]);
    assert!(per_core.apply_dynamic_menu_item(exit_idx));
}

fn assert_eq_f32(left: f32, right: f32) {
    assert!((left - right).abs() < 0.0001, "{left} != {right}");
}

#[test]
fn winwatch_renders_and_hit_tests_window_tiles() {
    let watch = WinWatch::parse("3\tacme\n4\tterm\n7\tedit /tmp/notes\n");
    assert_eq!(watch.labels.len(), 3);
    let (width, height) = (320, 200);
    let tiles = watch.tile_rects(width, height);
    assert_eq!(tiles.len(), 3);
    for &(_, x, y, w, h) in &tiles {
        assert!(x >= 0 && y >= 0 && w > 0 && h > 0);
        assert!(x + w as i32 <= width as i32);
        assert!(y + h as i32 <= height as i32);
    }
    for &(id, x, y, w, h) in &tiles {
        let center = (x + w as i32 / 2, y + h as i32 / 2);
        assert_eq!(watch.hit_test(center.0, center.1, width, height), Some(id));
    }
    assert_eq!(watch.hit_test(-5, -5, width, height), None);
    assert_eq!(watch.hit_test(319, 199, width, height), None);
    assert_eq!(WinWatch::wctl_path(7), "/dev/wsys/7/wctl");
    assert_eq!(WinWatch::wctl_command(), "unhide\ntop\n");
    let image = watch.render_tiles(width, height, Some(4));
    assert_eq!((image.width, image.height), (width, height));
    let active = tiles.iter().find(|(id, ..)| *id == 4).unwrap();
    let cx = active.1 + active.3 as i32 / 2;
    let cy = active.2 + active.4 as i32 / 2;
    let inactive = tiles.iter().find(|(id, ..)| *id == 3).unwrap();
    let ix = inactive.1 + 2;
    let iy = inactive.2 + 2;
    assert_ne!(image.pixel(cx as u32, cy as u32), image.pixel(ix as u32, iy as u32));
    assert_eq!(watch.render_tiles(width, height, None).width, width);
}
