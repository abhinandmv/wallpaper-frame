use super::*;

const GIB: u64 = 1 << 30;

fn mon(w: u32, h: u32, hz: u32) -> MonitorInfo {
    MonitorInfo {
        device: String::new(),
        width: w,
        height: h,
        refresh_hz: hz,
        dpi: 96,
    }
}

fn gpu(integrated: bool, vram: u64) -> AdapterInfo {
    AdapterInfo {
        name: "test".into(),
        luid: 1,
        vendor_id: 0,
        device_id: 0,
        dedicated_video_memory: vram,
        shared_system_memory: 8 * GIB,
        integrated,
        software: false,
    }
}

fn ctx(gpu: Option<AdapterInfo>, monitors: Vec<MonitorInfo>, fps_cap: u32) -> Context {
    Context {
        gpu,
        monitors,
        power: Power::default(),
        fps_cap,
    }
}

#[test]
fn knobs_monotonic_low_to_ultra() {
    let c = ctx(None, vec![mon(3840, 2160, 144)], 0);
    let k: Vec<_> = PRESETS
        .iter()
        .map(|q| QualityKnobs::for_preset(*q, &c))
        .collect();
    for w in k.windows(2) {
        let (a, b) = (&w[0], &w[1]);
        assert!(a.render_scale <= b.render_scale);
        assert!(a.fps <= b.fps && a.web_fps <= b.web_fps);
        assert!(a.particle_multiplier <= b.particle_multiplier);
        assert!(a.max_particles <= b.max_particles);
        assert!(a.bloom_passes <= b.bloom_passes && a.bloom as u8 <= b.bloom as u8);
        assert!(a.lighting <= b.lighting);
        assert!(a.msaa_samples <= b.msaa_samples);
        assert!(a.mip_bias >= b.mip_bias);
        assert!(a.max_texture_size <= b.max_texture_size);
        assert!(a.video_max_height <= b.video_max_height);
        assert!(a.idle_trim_after_secs <= b.idle_trim_after_secs);
    }
    assert!(!k[0].bloom && k[3].bloom);
}

#[test]
fn fps_respects_user_cap_and_refresh() {
    // Ultra has no own cap: refresh rate wins.
    assert_eq!(
        QualityKnobs::for_monitor(Quality::Ultra, 0, &mon(2560, 1440, 144)).fps,
        144
    );
    // User cap wins over refresh.
    assert_eq!(
        QualityKnobs::for_monitor(Quality::Ultra, 60, &mon(2560, 1440, 144)).fps,
        60
    );
    // Refresh wins over preset and user cap.
    let k = QualityKnobs::for_monitor(Quality::High, 120, &mon(1920, 1080, 50));
    assert_eq!((k.fps, k.web_fps), (50, 30));
    // Preset wins when lowest.
    assert_eq!(
        QualityKnobs::for_monitor(Quality::Low, 120, &mon(1920, 1080, 144)).fps,
        30
    );
    // Unknown refresh assumes 60.
    assert_eq!(
        QualityKnobs::for_monitor(Quality::Ultra, 0, &mon(1920, 1080, 0)).fps,
        60
    );
}

#[test]
fn video_decodes_at_monitor_size() {
    let m = mon(1920, 1080, 60);
    assert_eq!(
        QualityKnobs::for_monitor(Quality::High, 0, &m).video_max_height,
        u32::MAX
    );
    assert_eq!(
        QualityKnobs::for_monitor(Quality::Medium, 0, &m).video_max_height,
        1080
    );
    assert_eq!(
        QualityKnobs::for_monitor(Quality::Low, 0, &m).video_max_height,
        720
    );
}

#[test]
fn auto_igpu_laptop_1080p() {
    let mut c = ctx(Some(gpu(true, 128 << 20)), vec![mon(1920, 1080, 60)], 60);
    assert_eq!(auto_quality(&c), Quality::Medium);
    c.power.on_battery = true;
    assert_eq!(auto_quality(&c), Quality::Low);
}

#[test]
fn auto_dgpu_1440p_144hz() {
    let c = ctx(Some(gpu(false, 8 * GIB)), vec![mon(2560, 1440, 144)], 60);
    assert_eq!(auto_quality(&c), Quality::Ultra);
    // Uncapped 144 Hz is 4.3x the pixels of 1080p60: one step down.
    let c = ctx(Some(gpu(false, 8 * GIB)), vec![mon(2560, 1440, 144)], 0);
    assert_eq!(auto_quality(&c), Quality::High);
}

#[test]
fn auto_dual_4k() {
    let screens = vec![mon(3840, 2160, 60), mon(3840, 2160, 60)];
    assert_eq!(
        auto_quality(&ctx(Some(gpu(false, 8 * GIB)), screens.clone(), 60)),
        Quality::High
    );
    assert_eq!(
        auto_quality(&ctx(Some(gpu(false, 4 * GIB)), screens.clone(), 60)),
        Quality::Medium
    );
    assert_eq!(
        auto_quality(&ctx(Some(gpu(true, 0)), screens, 60)),
        Quality::Low
    );
}

#[test]
fn auto_no_gpu_is_low() {
    assert_eq!(
        auto_quality(&ctx(None, vec![mon(1920, 1080, 60)], 60)),
        Quality::Low
    );
}

#[test]
fn battery_downgrades() {
    let mut c = ctx(Some(gpu(false, 8 * GIB)), vec![mon(1920, 1080, 60)], 60);
    assert_eq!(auto_quality(&c), Quality::Ultra);
    c.power.on_battery = true;
    assert_eq!(auto_quality(&c), Quality::High);
    c.power.battery_saver = true;
    assert_eq!(auto_quality(&c), Quality::Medium);
    assert_eq!(
        QualityMode::Fixed(Quality::Ultra).resolve(&c),
        Quality::Ultra
    );
    assert_eq!(QualityMode::Auto.resolve(&c), Quality::Medium);
}

#[test]
fn hybrid_detection() {
    let warp = AdapterInfo {
        software: true,
        integrated: false,
        ..gpu(false, 0)
    };
    assert!(is_hybrid(&[gpu(true, 0), gpu(false, 8 * GIB)]));
    assert!(!is_hybrid(&[gpu(true, 0), warp.clone()]));
    assert!(!is_hybrid(&[gpu(false, 8 * GIB), warp]));
}

fn ms(v: f32) -> Duration {
    Duration::from_secs_f32(v / 1000.0)
}

/// Feeds `n` frames from `f(i)`, returns every change.
fn run(g: &mut Governor, n: usize, f: impl Fn(usize) -> f32) -> Vec<Quality> {
    (0..n).filter_map(|i| g.observe(ms(f(i)))).collect()
}

#[test]
fn governor_ignores_noise() {
    let mut g = Governor::new(Quality::High, 60);
    // Half the frames over the 16.7 ms budget, half well under, for 100 s.
    assert!(run(&mut g, 6000, |i| if i % 2 == 0 { 22.0 } else { 9.0 }).is_empty());
    // Occasional spikes.
    assert!(run(&mut g, 6000, |i| if i % 7 == 0 { 40.0 } else { 14.0 }).is_empty());
    assert_eq!(g.current(), Quality::High);
}

#[test]
fn governor_steps_down_on_sustained_slowness() {
    let mut g = Governor::new(Quality::Ultra, 60);
    // One slow window alone is not enough.
    assert!(run(&mut g, 60, |_| 25.0).is_empty());
    assert_eq!(run(&mut g, 60, |_| 25.0), vec![Quality::High]);
    // Still slow: keeps stepping, stops at Low.
    assert_eq!(
        run(&mut g, 600, |_| 25.0),
        vec![Quality::Medium, Quality::Low]
    );
    assert_eq!(g.current(), Quality::Low);
}

#[test]
fn governor_recovers_after_stable_period_with_backoff() {
    let mut g = Governor::new(Quality::High, 60);
    run(&mut g, 120, |_| 25.0);
    assert_eq!(g.current(), Quality::Medium);
    // Calm frames: needs 20 calm windows after one step down (10 doubled), not 10.
    assert!(run(&mut g, 60 * 19, |_| 5.0).is_empty());
    assert_eq!(run(&mut g, 60, |_| 5.0), vec![Quality::High]);
    // Never above the ceiling.
    assert!(run(&mut g, 60 * 200, |_| 5.0).is_empty());
    // Busy-but-fine frames (not calm) don't step up.
    let mut g = Governor::new(Quality::High, 60);
    run(&mut g, 120, |_| 25.0);
    assert!(run(&mut g, 60 * 200, |_| 14.0).is_empty());
}

#[test]
fn step_clamps() {
    assert_eq!(step(Quality::Low, -3), Quality::Low);
    assert_eq!(step(Quality::Ultra, 2), Quality::Ultra);
    assert_eq!(step(Quality::Medium, 1), Quality::High);
}

// Live smoke tests: read this machine, print, assert only what always holds.

#[test]
fn live_list_and_pick_adapters() {
    let list = list_adapters().expect("DXGI enumeration");
    for a in &list {
        println!("adapter: {a:?}");
    }
    assert!(
        !list.is_empty(),
        "expected at least one hardware adapter or WARP"
    );
    println!("hybrid: {}", is_hybrid(&list));
    for policy in [
        GpuPolicy::Auto,
        GpuPolicy::PowerSaving,
        GpuPolicy::HighPerformance,
        GpuPolicy::Adapter(list[0].luid),
    ] {
        match pick_adapter(policy, false) {
            Ok(p) => {
                println!("{policy:?} -> {}", p.info.name);
                assert!(!p.info.software);
            }
            Err(e) => println!("{policy:?} -> no hardware adapter ({e})"),
        }
    }
    if let Some(hw) = list.iter().find(|a| !a.software) {
        assert_eq!(
            pick_adapter(GpuPolicy::Adapter(hw.luid), false)
                .unwrap()
                .info
                .luid,
            hw.luid
        );
    }
}

#[test]
fn live_probe_context_and_monitors() {
    let m = monitors();
    for x in &m {
        println!("monitor: {x:?}");
    }
    assert!(m.iter().all(|x| x.width > 0 && x.height > 0));
    let c = Context::probe(GpuPolicy::Auto, 60);
    println!("power: {:?}", c.power);
    println!("gpu: {:?}", c.gpu.as_ref().map(|g| &g.name));
    let q = auto_quality(&c);
    println!("auto preset: {q:?}");
    println!("knobs: {:?}", QualityKnobs::for_preset(q, &c));
}
