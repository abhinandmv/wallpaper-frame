//! Behaviour of emitters, initializers, operators, children and buffers on small presets.

use wf_particles::{ChildKind, Renderer, Simulation, effective_cap, hsv_to_rgb, neutral_tuning};
use wf_scene::{ParticleSystem, ParticleTuning};

const DT: f32 = 1.0 / 60.0;

fn preset(json: &str) -> ParticleSystem {
    ParticleSystem::parse(json).unwrap()
}

fn sim(json: &str) -> Simulation {
    Simulation::new(&preset(json), &neutral_tuning(), 1, 1.0, &mut |_| None)
}

fn run(s: &mut Simulation, seconds: f32) {
    for _ in 0..(seconds / DT).round() as usize {
        s.step(DT);
    }
}

/// One particle at the origin that lives `life` seconds, plus extra modules.
fn single(life: f32, initializers: &str, operators: &str) -> Simulation {
    sim(&format!(
        r#"{{ "maxcount": 10,
            "emitter": [{{ "name": "sphererandom", "rate": 0, "instantaneous": 1, "distancemax": 0 }}],
            "initializer": [{{ "name": "lifetimerandom", "min": {life}, "max": {life} }} {initializers}],
            "operator": [{operators}] }}"#
    ))
}

#[test]
fn emitter_rate_spawns_particles_per_second() {
    let mut s = sim(r#"{ "maxcount": 1000,
        "emitter": [{ "name": "boxrandom", "rate": 10, "distancemax": 50 }],
        "initializer": [{ "name": "lifetimerandom", "min": 100, "max": 100 }] }"#);
    run(&mut s, 1.0);
    assert!((9..=11).contains(&s.live()), "{}", s.live());
    run(&mut s, 2.0);
    assert!((29..=31).contains(&s.live()), "{}", s.live());
    for i in s.instances() {
        assert!(i.position.iter().all(|c| c.abs() <= 50.0));
    }
}

#[test]
fn instantaneous_burst_fires_once() {
    let mut s = sim(r#"{ "maxcount": 100,
        "emitter": [{ "name": "sphererandom", "rate": 0, "instantaneous": 25, "distancemax": 10 }],
        "initializer": [{ "name": "lifetimerandom", "min": 50, "max": 50 }] }"#);
    s.step(DT);
    assert_eq!(s.live(), 25);
    run(&mut s, 2.0);
    assert_eq!(s.live(), 25);
}

#[test]
fn emitter_delay_and_duration_bound_emission() {
    let mut s = sim(r#"{ "maxcount": 100,
        "emitter": [{ "name": "boxrandom", "rate": 10, "delay": 0.5, "duration": 1 }],
        "initializer": [{ "name": "lifetimerandom", "min": 50, "max": 50 }] }"#);
    run(&mut s, 0.45);
    assert_eq!(s.live(), 0);
    run(&mut s, 3.0);
    assert!((9..=11).contains(&s.live()), "{}", s.live());
}

#[test]
fn particles_die_at_end_of_lifetime() {
    let mut s = sim(r#"{ "maxcount": 100,
        "emitter": [{ "name": "sphererandom", "rate": 0, "instantaneous": 10 }],
        "initializer": [{ "name": "lifetimerandom", "min": 1, "max": 1 }] }"#);
    for _ in 0..59 {
        s.step(DT);
    }
    assert_eq!(s.live(), 10);
    assert!(s.instances().iter().all(|i| i.age > 0.95 && i.age < 1.0));
    s.step(DT);
    s.step(DT);
    assert_eq!(s.live(), 0);
    assert!(s.instances().is_empty());
}

#[test]
fn gravity_is_integrated_and_drag_slows() {
    let mut s = single(10.0, "", r#"{ "name": "movement", "gravity": "0 -100 0" }"#);
    run(&mut s, 1.0);
    let p = s.instances()[0];
    // Semi-implicit Euler: g dt^2 n(n+1)/2 with n = 60.
    assert!((p.position[1] + 50.83).abs() < 0.1, "{:?}", p.position);
    assert!((p.velocity[1] + 100.0).abs() < 0.1);
    assert_eq!(p.position[0], 0.0);

    let mut d = single(
        10.0,
        r#", { "name": "velocityrandom", "min": "100 0 0", "max": "100 0 0" }"#,
        r#"{ "name": "movement", "drag": 2 }"#,
    );
    run(&mut d, 1.0);
    let v = d.instances()[0].velocity[0];
    assert!(v > 5.0 && v < 25.0, "{v}");
}

#[test]
fn without_movement_operator_particles_stay_put() {
    let mut s = single(
        10.0,
        r#", { "name": "velocityrandom", "min": "100 0 0", "max": "100 0 0" }"#,
        "",
    );
    run(&mut s, 1.0);
    assert_eq!(s.instances()[0].position, [0.0; 3]);
}

#[test]
fn alpha_fade_ramps_in_and_out() {
    let mut s = single(
        1.0,
        "",
        r#"{ "name": "alphafade", "fadeintime": 0.2, "fadeouttime": 0.3 }"#,
    );
    let mut alpha_at = |until: f32| {
        while s.instances().first().is_none_or(|i| i.age < until) {
            s.step(0.01);
        }
        let i = s.instances()[0];
        (i.age, i.color[3])
    };
    let (t, a) = alpha_at(0.1);
    assert!((a - t / 0.2).abs() < 1e-3, "{t} {a}");
    let (_, a) = alpha_at(0.5);
    assert_eq!(a, 1.0);
    let (t, a) = alpha_at(0.85);
    assert!((a - (1.0 - t) / 0.3).abs() < 1e-3, "{t} {a}");
}

#[test]
fn size_and_colour_change_over_life() {
    let mut s = single(
        1.0,
        r#", { "name": "sizerandom", "min": 10, "max": 10 }"#,
        r#"{ "name": "sizechange", "starttime": 0, "endtime": 1, "startvalue": 1, "endvalue": 3 },
           { "name": "colorchange", "startvalue": "1 0 0", "endvalue": "0 0 1" }"#,
    );
    run(&mut s, 0.5);
    let i = s.instances()[0];
    let t = i.age;
    assert!((i.size - 10.0 * (1.0 + 2.0 * t)).abs() < 1e-3, "{}", i.size);
    assert!(
        (i.color[0] - (1.0 - t)).abs() < 1e-4 && i.color[1] == 0.0 && (i.color[2] - t).abs() < 1e-4
    );
}

#[test]
fn oscillators_stay_within_their_ranges() {
    let mut s = sim(r#"{ "maxcount": 200,
        "emitter": [{ "name": "sphererandom", "rate": 0, "instantaneous": 200, "distancemax": 0 }],
        "initializer": [{ "name": "lifetimerandom", "min": 10, "max": 10 }, { "name": "sizerandom", "min": 10, "max": 10 }],
        "operator": [
            { "name": "oscillatesize", "frequencymin": 1, "frequencymax": 2, "scalemin": 0.5, "scalemax": 1.5 },
            { "name": "oscillatealpha", "frequencymin": 1, "frequencymax": 2, "scalemin": 0.2, "scalemax": 0.8 },
            { "name": "oscillateposition", "frequencymin": 1, "frequencymax": 1, "scalemin": 20, "scalemax": 20, "mask": "1 0 0" } ] }"#);
    let mut seen_x = 0.0f32;
    for _ in 0..120 {
        s.step(DT);
        for i in s.instances() {
            assert!((5.0 - 1e-3..=15.0 + 1e-3).contains(&i.size), "{}", i.size);
            assert!((0.2 - 1e-3..=0.8 + 1e-3).contains(&i.color[3]));
            assert!(i.position[0].abs() <= 40.0 + 1e-3 && i.position[1] == 0.0);
            seen_x = seen_x.max(i.position[0].abs());
        }
    }
    assert!(seen_x > 10.0);
}

#[test]
fn colour_initializers_follow_their_ranges() {
    let mut s = sim(r#"{ "maxcount": 4000,
        "emitter": [{ "name": "sphererandom", "rate": 0, "instantaneous": 4000 }],
        "initializer": [{ "name": "colorrandom", "min": "0 0 0", "max": "255 255 255" }] }"#);
    s.step(DT);
    let n = s.live() as f32;
    let mean = s.instances().iter().map(|i| i.color[0]).sum::<f32>() / n;
    assert!((mean - 0.5).abs() < 0.03, "{mean}");
    // One shared blend factor: grey ramp, never off-axis colours.
    assert!(
        s.instances()
            .iter()
            .all(|i| i.color[0] == i.color[1] && i.color[1] == i.color[2])
    );

    let mut h = sim(r#"{ "maxcount": 2000,
        "emitter": [{ "name": "sphererandom", "rate": 0, "instantaneous": 2000 }],
        "initializer": [{ "name": "hsvcolorrandom", "huemin": 0.7, "huemax": 0.8, "saturationmin": 1, "valuemin": 1 }] }"#);
    h.step(DT);
    for i in h.instances() {
        let c = &i.color;
        // Violet..magenta-ish at full saturation and value: green is off, blue is full.
        assert!(c[1] < 1e-4 && (c[2] - 1.0).abs() < 1e-4, "{c:?}");
    }
    assert_eq!(hsv_to_rgb(0.75, 1.0, 1.0), [0.5, 0.0, 1.0]);
}

#[test]
fn size_random_exponent_skews_towards_minimum() {
    let mk = |exp: f32| {
        let mut s = sim(&format!(
            r#"{{ "maxcount": 5000, "emitter": [{{ "name": "sphererandom", "rate": 0, "instantaneous": 5000 }}],
                "initializer": [{{ "name": "sizerandom", "min": 20, "max": 620, "exponent": {exp} }}] }}"#
        ));
        s.step(DT);
        s.instances().iter().map(|i| i.size).sum::<f32>() / 5000.0
    };
    // E[min + (max - min) u^exp] = min + (max - min) / (exp + 1)
    assert!((mk(1.0) - 320.0).abs() < 10.0);
    assert!((mk(3.0) - 170.0).abs() < 10.0);
}

#[test]
fn rotation_and_angular_movement_spin_the_sprite() {
    let mut s = single(
        10.0,
        r#", { "name": "rotationrandom", "min": 1, "max": 1 }, { "name": "angularvelocityrandom", "min": 2, "max": 2 }"#,
        r#"{ "name": "angularmovement" }"#,
    );
    s.step(DT);
    let r0 = s.instances()[0].rotation;
    assert_eq!((r0[0], r0[1]), (0.0, 0.0));
    run(&mut s, 1.0);
    let r1 = s.instances()[0].rotation[2];
    assert!((r1 - r0[2] - 2.0).abs() < 0.01, "{r0:?} {r1}");
}

#[test]
fn turbulence_moves_particles_smoothly() {
    let mut s = sim(r#"{ "maxcount": 300,
        "emitter": [{ "name": "boxrandom", "rate": 0, "instantaneous": 300, "distancemax": 400 }],
        "initializer": [{ "name": "lifetimerandom", "min": 20, "max": 20 }],
        "operator": [{ "name": "movement" }, { "name": "turbulence", "scale": 0.01, "speedmin": 200, "speedmax": 200, "timescale": 1 }] }"#);
    s.step(DT);
    let start: Vec<_> = s.instances().iter().map(|i| i.position).collect();
    let mut prev: Vec<_> = s.instances().iter().map(|i| i.velocity).collect();
    for _ in 0..120 {
        s.step(DT);
        for (i, p) in s.instances().iter().zip(&prev) {
            let dv = ((i.velocity[0] - p[0]).powi(2) + (i.velocity[1] - p[1]).powi(2)).sqrt();
            assert!(dv <= 200.0 * DT * 1.75 + 1e-3, "jerk {dv}");
            assert_eq!(i.velocity[2], 0.0, "default mask keeps z still");
        }
        prev = s.instances().iter().map(|i| i.velocity).collect();
    }
    let moved = s
        .instances()
        .iter()
        .zip(&start)
        .filter(|(i, s0)| (i.position[0] - s0[0]).abs() > 5.0)
        .count();
    assert!(moved > 200, "{moved}");
}

#[test]
fn control_point_follows_cursor_and_attracts_or_repels() {
    let cps = r#""controlpoint": [{ "id": 0, "flags": 0, "offset": "0 0 0" }, { "id": 1, "flags": 1, "offset": "0 0 0" }]"#;
    let make = |scale: f32| {
        sim(&format!(
            r#"{{ "maxcount": 1, {cps},
            "emitter": [{{ "name": "sphererandom", "rate": 0, "instantaneous": 1, "distancemax": 0 }}],
            "initializer": [{{ "name": "lifetimerandom", "min": 10, "max": 10 }}],
            "operator": [{{ "name": "movement" }}, {{ "name": "controlpointattract", "controlpoint": 1, "scale": {scale}, "threshold": 500 }}] }}"#
        ))
    };
    let mut pull = make(500.0);
    pull.set_cursor(Some([100.0, 0.0, 0.0]));
    run(&mut pull, 0.3);
    assert_eq!(pull.control_points()[1], [100.0, 0.0, 0.0]);
    assert_eq!(pull.control_points()[0], [0.0; 3]);
    assert!(pull.instances()[0].position[0] > 5.0);

    let mut push = make(-500.0);
    push.set_cursor(Some([100.0, 0.0, 0.0]));
    run(&mut push, 0.3);
    assert!(push.instances()[0].position[0] < -5.0);

    let mut far = make(500.0);
    far.set_cursor(Some([1000.0, 0.0, 0.0]));
    run(&mut far, 0.3);
    assert_eq!(far.instances()[0].position, [0.0; 3], "outside threshold");
}

#[test]
fn vortex_pushes_tangentially() {
    let mut s = sim(r#"{ "maxcount": 1,
        "emitter": [{ "name": "boxrandom", "rate": 0, "instantaneous": 1, "distancemin": "100 0 0", "distancemax": "100 0 0", "sign": "1 0 0" }],
        "initializer": [{ "name": "lifetimerandom", "min": 10, "max": 10 }],
        "operator": [{ "name": "vortex", "distanceinner": 0, "distanceouter": 200, "speedinner": 600, "speedouter": 600 }] }"#);
    s.step(DT);
    let i = s.instances()[0];
    assert_eq!(i.position, [100.0, 0.0, 0.0]);
    assert!(
        i.velocity[1] > 9.0 && i.velocity[0].abs() < 1e-3,
        "{:?}",
        i.velocity
    );
}

#[test]
fn emitter_sign_speed_and_directions() {
    let mut s = sim(r#"{ "maxcount": 500,
        "emitter": [{ "name": "sphererandom", "rate": 0, "instantaneous": 500, "distancemin": 10, "distancemax": 20,
                      "directions": "1 1 0", "sign": "0 1 0", "speedmin": 50, "speedmax": 50 }],
        "initializer": [{ "name": "lifetimerandom", "min": 10, "max": 10 }] }"#);
    s.step(DT);
    for i in s.instances() {
        assert!(i.position[1] >= 0.0 && i.position[2] == 0.0);
        let speed = (i.velocity[0].powi(2) + i.velocity[1].powi(2)).sqrt();
        assert!((speed - 50.0).abs() < 1e-2 || i.position == [0.0; 3]);
    }
    // a zero sign leaves that axis free in both directions
    assert!(s.instances().iter().any(|i| i.position[0] < 0.0) && s.instances().iter().any(|i| i.position[0] > 0.0));
}

#[test]
fn max_count_caps_live_particles() {
    let mut s = sim(r#"{ "maxcount": 50,
        "emitter": [{ "name": "boxrandom", "rate": 1000 }],
        "initializer": [{ "name": "lifetimerandom", "min": 10, "max": 10 }] }"#);
    run(&mut s, 1.0);
    assert_eq!(s.live(), 50);
    assert_eq!(s.capacity(), 50);
}

#[test]
fn quality_and_count_override_scale_caps_and_rates() {
    assert_eq!(effective_cap(10, 0.05, 1.0), 0);
    assert_eq!(effective_cap(60, 0.05, 1.0), 3);
    assert_eq!(effective_cap(3, 1.0, 0.2), 1);
    assert_eq!(effective_cap(800, 1.0, 0.75), 600);
    assert_eq!(
        effective_cap(u32::MAX, 1e9, 1.0),
        wf_particles::MAX_PARTICLES
    );

    let json = r#"{ "maxcount": 1000, "emitter": [{ "name": "boxrandom", "rate": 100 }],
        "initializer": [{ "name": "lifetimerandom", "min": 100, "max": 100 }] }"#;
    let mut half = Simulation::new(&preset(json), &neutral_tuning(), 3, 0.5, &mut |_| None);
    run(&mut half, 1.0);
    assert_eq!(half.capacity(), 500);
    assert!((49..=51).contains(&half.live()), "{}", half.live());
}

#[test]
fn instance_tuning_scales_and_recolours() {
    let json = r#"{ "maxcount": 100, "emitter": [{ "name": "sphererandom", "rate": 0, "instantaneous": 10 }],
        "initializer": [{ "name": "sizerandom", "min": 10, "max": 10 }, { "name": "lifetimerandom", "min": 2, "max": 2 },
                        { "name": "alpharandom", "min": 0.5, "max": 0.5 }, { "name": "velocityrandom", "min": "10 0 0", "max": "10 0 0" },
                        { "name": "colorrandom", "min": "255 0 0", "max": "255 0 0" }] }"#;
    let tuning = ParticleTuning {
        count: 0.5,
        size: 2.0,
        speed: 3.0,
        lifetime: 0.5,
        alpha: 1.5,
        brightness: 2.0,
        color: Some([0.0, 1.0, 0.0]),
        ..neutral_tuning()
    };
    let mut s = Simulation::new(&preset(json), &tuning, 1, 1.0, &mut |_| None);
    s.step(DT);
    assert_eq!(s.capacity(), 50);
    let i = s.instances()[0];
    assert_eq!(i.size, 20.0);
    assert_eq!(i.velocity, [30.0, 0.0, 0.0]);
    assert_eq!(i.color, [0.0, 2.0, 0.0, 0.75]);
    run(&mut s, 1.01);
    assert_eq!(s.live(), 0, "lifetime halved to 1s");
}

#[test]
fn children_follow_spawn_and_die_with_parents() {
    let parent = r#"{ "maxcount": 5,
        "emitter": [{ "name": "sphererandom", "rate": 0, "instantaneous": 5, "distancemax": 0 }],
        "initializer": [{ "name": "lifetimerandom", "min": 0.5, "max": 0.5 }],
        "children": [
            { "name": "boom.json", "type": "eventdeath" },
            { "name": "puff.json", "type": "eventspawn", "maxcount": 4 },
            { "name": "trail.json", "type": "eventfollow" },
            { "name": "glow.json", "origin": "0 100 0" },
            { "name": "nowhere.json" } ] }"#;
    let burst = r#"{ "maxcount": 100, "emitter": [{ "name": "sphererandom", "rate": 0, "instantaneous": 3, "distancemax": 0 }],
        "initializer": [{ "name": "lifetimerandom", "min": 5, "max": 5 }] }"#;
    let rate = r#"{ "maxcount": 1000, "emitter": [{ "name": "sphererandom", "rate": 60, "distancemax": 0 }],
        "initializer": [{ "name": "lifetimerandom", "min": 5, "max": 5 }] }"#;
    let mut load = |path: &str| match path {
        "boom.json" | "puff.json" => Some(preset(burst)),
        "trail.json" | "glow.json" => Some(preset(rate)),
        _ => None,
    };
    let mut s = Simulation::new(&preset(parent), &neutral_tuning(), 9, 1.0, &mut load);
    assert!(
        s.unknown_modules()
            .iter()
            .any(|u| u == "child-missing:nowhere.json")
    );
    let kinds: Vec<_> = s.children().iter().map(|c| c.kind).collect();
    assert_eq!(
        kinds,
        [
            ChildKind::OnDeath,
            ChildKind::OnSpawn,
            ChildKind::Follow,
            ChildKind::Static
        ]
    );
    s.step(DT);
    let c = s.children();
    assert_eq!(c[0].sim.live(), 0);
    assert_eq!(c[1].sim.live(), 4, "spawn bursts capped by child maxcount");
    run(&mut s, 0.6);
    let c = s.children();
    assert_eq!(s.live(), 0);
    assert_eq!(c[0].sim.live(), 15, "3 per parent death");
    // 5 parents x 60/s x 0.5s.
    assert!(
        (120..=180).contains(&c[2].sim.live()),
        "{}",
        c[2].sim.live()
    );
    // Static child emits on its own around its origin.
    assert!((33..=39).contains(&c[3].sim.live()), "{}", c[3].sim.live());
    assert!(
        c[3].sim
            .instances()
            .iter()
            .all(|i| i.position == [0.0, 100.0, 0.0])
    );
}

#[test]
fn same_seed_gives_identical_frames() {
    let json = r#"{ "maxcount": 500, "emitter": [{ "name": "sphererandom", "rate": 200, "distancemax": 100 }],
        "initializer": [{ "name": "velocityrandom" }, { "name": "sizerandom" }, { "name": "colorrandom" }],
        "operator": [{ "name": "movement", "gravity": "0 -10 0" }, { "name": "turbulence" }] }"#;
    let make = |seed| {
        let mut s = Simulation::new(&preset(json), &neutral_tuning(), seed, 1.0, &mut |_| None);
        run(&mut s, 1.0);
        s.instances().to_vec()
    };
    assert_eq!(make(5), make(5));
    assert_ne!(make(5), make(6));
}

#[test]
fn rope_trail_keeps_history_per_particle() {
    let mut s = sim(r#"{ "maxcount": 20,
        "emitter": [{ "name": "sphererandom", "rate": 0, "instantaneous": 20, "distancemax": 0 }],
        "initializer": [{ "name": "lifetimerandom", "min": 0.5, "max": 3 }, { "name": "velocityrandom", "min": "100 0 0", "max": "100 0 0" }],
        "operator": [{ "name": "movement" }],
        "renderer": [{ "name": "ropetrail", "length": 0.4, "segments": 4 }] }"#);
    assert_eq!(
        *s.renderer(),
        Renderer::RopeTrail {
            length: 0.4,
            segments: 4
        }
    );
    assert_eq!(s.trail_stride(), 5);
    run(&mut s, 1.0);
    assert!(
        s.live() > 0 && s.live() < 20,
        "some died, compaction exercised"
    );
    let pts = s.trail_points();
    assert_eq!(pts.len(), s.live() * 5);
    for (n, inst) in s.instances().iter().enumerate() {
        let t = &pts[n * 5..n * 5 + 5];
        assert_eq!(t[0], inst.position);
        // History trails behind: x decreases along the strip.
        assert!(t.windows(2).all(|w| w[1][0] <= w[0][0]), "{t:?}");
        assert!(t[4][0] < inst.position[0] - 20.0, "{t:?}");
    }
}

#[test]
fn sprite_frames_by_animation_mode() {
    let mut s = sim(r#"{ "maxcount": 200, "animationmode": "randomframe",
        "emitter": [{ "name": "sphererandom", "rate": 0, "instantaneous": 200 }] }"#);
    s.set_sprite_frames(4);
    s.step(DT);
    let mut seen = [0; 4];
    for i in s.instances() {
        assert!(i.frame.fract() == 0.0 && (0.0..4.0).contains(&i.frame));
        seen[i.frame as usize] += 1;
    }
    assert!(seen.iter().all(|&n| n > 20), "{seen:?}");

    let mut q = single(1.0, "", "");
    q.set_sprite_frames(10);
    run(&mut q, 0.55);
    assert_eq!(q.instances()[0].frame, 5.0);
}

#[test]
fn sequence_between_control_points_lines_particles_up() {
    let mut s = sim(r#"{ "maxcount": 11, "renderer": [{ "name": "rope" }],
        "controlpoint": [{ "id": 0, "offset": "0 0 0" }, { "id": 1, "offset": "100 50 0" }],
        "emitter": [{ "name": "sphererandom", "rate": 0, "instantaneous": 11, "distancemax": 0 }],
        "initializer": [{ "name": "lifetimerandom", "min": 5, "max": 5 },
                        { "name": "mapsequencebetweencontrolpoints", "count": 11 }] }"#);
    s.step(DT);
    assert_eq!(*s.renderer(), Renderer::Rope { subdivision: 0 });
    for (k, i) in s.instances().iter().enumerate() {
        let t = k as f32 / 10.0;
        assert!(
            (i.position[0] - 100.0 * t).abs() < 1e-3 && (i.position[1] - 50.0 * t).abs() < 1e-3
        );
    }
}

#[test]
fn sequence_around_control_point_makes_a_ring() {
    let mut s = sim(r#"{ "maxcount": 8,
        "emitter": [{ "name": "sphererandom", "rate": 0, "instantaneous": 8, "distancemin": 50, "distancemax": 50, "directions": "1 1 0" }],
        "initializer": [{ "name": "mapsequencearoundcontrolpoint", "count": 8, "speedmin": "10 0 0", "speedmax": "10 0 0" }] }"#);
    s.step(DT);
    for (k, i) in s.instances().iter().enumerate() {
        let a = k as f32 / 8.0 * std::f32::consts::TAU;
        let r = (i.position[0].powi(2) + i.position[1].powi(2)).sqrt();
        assert!(r <= 50.0 + 1e-3);
        assert!(
            (i.velocity[0] - 10.0 * a.cos()).abs() < 1e-3
                && (i.velocity[1] - 10.0 * a.sin()).abs() < 1e-3
        );
    }
}

#[test]
fn remap_and_cap_velocity_operators() {
    let mut s = single(
        10.0,
        r#", { "name": "velocityrandom", "min": "500 0 0", "max": "500 0 0" }"#,
        r#"{ "name": "movement" }, { "name": "capvelocity", "maxspeed": 50 }"#,
    );
    s.step(DT);
    assert!((s.instances()[0].velocity[0] - 50.0).abs() < 1e-3);

    let mut r = single(
        1.0,
        "",
        r#"{ "name": "remapvalue", "output": "size", "outputrangemin": 0, "outputrangemax": 100 }"#,
    );
    run(&mut r, 0.5);
    let i = r.instances()[0];
    assert!((i.size - 100.0 * i.age).abs() < 1e-2);
}

#[test]
fn start_time_prewarms_and_unknown_modules_are_listed() {
    let s = sim(r#"{ "maxcount": 100, "starttime": 2,
        "emitter": [{ "name": "boxrandom", "rate": 10 }, { "name": "conerandom", "rate": 1 }],
        "initializer": [{ "name": "lifetimerandom", "min": 50, "max": 50 }, { "name": "glitter" }],
        "operator": [{ "name": "boids" }], "renderer": [{ "name": "hologram" }, { "name": "sprite" }] }"#);
    assert!((s.time() - 2.0).abs() < 1e-3);
    assert!((19..=23).contains(&s.live()), "{}", s.live());
    assert_eq!(
        s.unknown_modules(),
        [
            "emitter:conerandom",
            "initializer:glitter",
            "operator:boids",
            "renderer:hologram"
        ]
    );
    assert_eq!(*s.renderer(), Renderer::Sprite);
}

#[test]
fn steady_state_does_not_allocate_with_ten_thousand_particles() {
    // A death-burst child covers the event buffer and child buffers too.
    let spark = r#"{ "maxcount": 3000, "emitter": [{ "name": "sphererandom", "rate": 0, "instantaneous": 1 }],
        "initializer": [{ "name": "lifetimerandom", "min": 0.2, "max": 0.2 }] }"#;
    let json = r#"{ "maxcount": 12000,
        "emitter": [{ "name": "sphererandom", "rate": 6000, "distancemax": 300 }],
        "initializer": [{ "name": "lifetimerandom", "min": 1, "max": 2 }, { "name": "velocityrandom" }, { "name": "colorrandom" }],
        "operator": [{ "name": "movement", "gravity": "0 -50 0" }, { "name": "alphafade" }, { "name": "turbulence" },
                     { "name": "oscillatesize" }],
        "renderer": [{ "name": "ropetrail", "segments": 6 }],
        "children": [{ "name": "spark", "type": "eventdeath" }] }"#;
    let mut s = Simulation::new(&preset(json), &neutral_tuning(), 2, 1.0, &mut |_| {
        Some(preset(spark))
    });
    run(&mut s, 2.0);
    assert!(s.live() > 8000, "{}", s.live());
    let reserved = s.buffer_capacity();
    let started = std::time::Instant::now();
    run(&mut s, 3.0);
    let per_frame = started.elapsed() / 180;
    assert_eq!(s.buffer_capacity(), reserved);
    assert!(s.live() > 8000 && s.children()[0].sim.live() > 100);
    println!(
        "~{} particles: {per_frame:?} per frame (this build profile)",
        s.live()
    );
}

/// An emitter that follows the bass band of the stereo mix: nothing below 10% level, 20/s at full.
fn audio_emitter(extra: &str) -> Simulation {
    sim(&format!(
        r#"{{ "maxcount": 1000,
            "emitter": [{{ "name": "boxrandom", "rate": 20, "distancemax": 10,
                           "audioprocessingmode": 3, "audioprocessingbounds": "0.1 1",
                           "audioprocessingfrequencystart": 0, "audioprocessingfrequencyend": 1 {extra} }}],
            "initializer": [{{ "name": "lifetimerandom", "min": 100, "max": 100 }}] }}"#
    ))
}

#[test]
fn audio_reactive_emitters_follow_the_spectrum() {
    // never fed audio: silence, below the threshold
    let mut plain = audio_emitter("");
    run(&mut plain, 1.0);
    assert_eq!(plain.live(), 0);

    let quiet = [0.0f32; 64];
    let mut loud = [0.0f32; 64];
    loud[..8].fill(1.0); // the first 2 of 16 bands
    let mut silent = audio_emitter("");
    silent.set_audio(&quiet, &quiet);
    run(&mut silent, 1.0);
    assert_eq!(silent.live(), 0, "silence is below the threshold");
    let mut bass = audio_emitter("");
    bass.set_audio(&loud, &loud);
    run(&mut bass, 1.0);
    assert!((19..=21).contains(&bass.live()), "full rate at full level: {}", bass.live());

    // treble does not count for a bass-band emitter; the right-only mode ignores the left side
    let mut treble = [0.0f32; 64];
    treble[56..].fill(1.0);
    let mut high = audio_emitter("");
    high.set_audio(&treble, &treble);
    run(&mut high, 1.0);
    assert!(high.live() <= 3, "{}", high.live());
    let mut left_only = sim(r#"{ "maxcount": 1000,
        "emitter": [{ "name": "boxrandom", "rate": 20, "audioprocessingmode": 2, "audioprocessingbounds": "0 1" }],
        "initializer": [{ "name": "lifetimerandom", "min": 100, "max": 100 }] }"#);
    left_only.set_audio(&loud, &quiet);
    run(&mut left_only, 1.0);
    assert_eq!(left_only.live(), 0, "mode 2 listens to the right channel only");
}

#[test]
fn audio_scales_turbulent_speed_and_vortex_strength() {
    let speed = |audio: Option<f32>| {
        let mut s = single(
            10.0,
            r#", { "name": "turbulentvelocityrandom", "speedmin": 100, "speedmax": 100, "audioprocessingmode": 3, "audioprocessingbounds": "0.5 1" }"#,
            "",
        );
        if let Some(level) = audio {
            s.set_audio(&[level; 16], &[level; 16]);
        }
        s.step(DT);
        let v = s.instances()[0].velocity;
        (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
    };
    assert!(speed(None) < 0.5, "silence without audio");
    assert!(speed(Some(0.4)) < 0.5, "below the 0.5 threshold: {}", speed(Some(0.4)));
    assert!((speed(Some(0.75)) - 50.0).abs() < 0.5, "halfway through the bounds: {}", speed(Some(0.75)));
    assert!((speed(Some(1.0)) - 100.0).abs() < 0.5);

    let swirl = |level: f32| {
        let mut s = single(
            10.0,
            r#", { "name": "positionoffsetrandom", "distance": 0 }"#,
            r#"{ "name": "vortex", "distanceinner": 0, "speedinner": 300, "distanceouter": 1000, "speedouter": 300,
                 "offset": "-50 0 0", "audioprocessingmode": 3, "audioprocessingbounds": "0 1" }"#,
        );
        s.set_audio(&[level; 16], &[level; 16]);
        run(&mut s, 0.1);
        let v = s.instances()[0].velocity;
        (v[0] * v[0] + v[1] * v[1]).sqrt()
    };
    assert!(swirl(0.0) < 1e-3 && swirl(1.0) > 20.0, "{} {}", swirl(0.0), swirl(1.0));
}

#[test]
fn sphere_without_directions_spawns_a_flat_ring() {
    let mut s = sim(r#"{ "maxcount": 64,
        "emitter": [{ "name": "sphererandom", "rate": 0, "instantaneous": 64, "distancemin": 80, "distancemax": 80 }],
        "initializer": [{ "name": "lifetimerandom", "min": 5, "max": 5 }] }"#);
    s.step(DT);
    assert_eq!(s.instances().len(), 64);
    for i in s.instances() {
        let r = (i.position[0].powi(2) + i.position[1].powi(2)).sqrt();
        assert!(i.position[2].abs() < 1e-3 && (r - 80.0).abs() < 1e-2, "off the ring: {:?}", i.position);
    }
}

#[test]
fn scene_space_systems_take_the_object_transform_at_emission_only() {
    let json = |flags: i32| {
        format!(
            r#"{{ "maxcount": 64, "flags": {flags},
                "emitter": [{{ "name": "sphererandom", "rate": 0, "instantaneous": 64, "distancemin": 10, "distancemax": 10 }}],
                "initializer": [{{ "name": "lifetimerandom", "min": 5, "max": 5 }}] }}"#
        )
    };
    let stretch = [[4.0, 0.0, 0.0], [0.0, 2.0, 0.0], [0.0, 0.0, 1.0]];
    let mut local = sim(&json(0));
    assert!(!local.place_in_scene(stretch), "object space: the caller draws with the object transform");
    local.step(DT);
    assert!(local.instances().iter().all(|i| i.position[0].abs() <= 10.01));
    let mut scene = sim(&json(1));
    assert!(scene.place_in_scene(stretch));
    scene.step(DT);
    // the emitter ring is stretched into an ellipse of radii 40 x 20
    assert!(scene.instances().iter().any(|i| i.position[0].abs() > 30.0));
    assert!(scene.instances().iter().all(|i| i.position[0].abs() <= 40.01 && i.position[1].abs() <= 20.01));
}
