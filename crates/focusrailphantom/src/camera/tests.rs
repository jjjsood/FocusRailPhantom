// SPDX-License-Identifier: GPL-3.0-only

use std::sync::Arc;
use std::time::Duration;

use super::*;
use crate::clock::VirtualClock;

/// 50 ms lag, 100 ms exposure, 1 s per write, no flash, no drain.
fn params() -> CameraParams {
    CameraParams {
        shutter_lag_s: 0.05,
        exposure_s: 0.1,
        flash_recycle_s: None,
        buffer_shots: 8,
        write_s: 1.0,
        card_shots: 1_000,
        battery_capacity: 100.0,
        drain_per_shot: 0.0,
        drain_per_s_awake: 0.0,
        drain_per_s_asleep: 0.0,
        sleep_after_s: 60.0,
        wake_s: 0.5,
    }
}

fn camera(params: CameraParams) -> (Camera<VirtualClock>, Arc<VirtualClock>) {
    let clock = Arc::new(VirtualClock::new());
    let camera = Camera::new(params, clock.clone()).expect("valid parameters");
    (camera, clock)
}

fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

#[test]
fn shot_timing_follows_lag_exposure_and_write() {
    let triples = [(50, 100, 1_000), (0, 0, 0), (200, 500, 0), (1, 2_000, 300)];
    for (lag, exposure, write) in triples {
        let (camera, clock) = camera(CameraParams {
            shutter_lag_s: ms(lag).as_secs_f64(),
            exposure_s: ms(exposure).as_secs_f64(),
            write_s: ms(write).as_secs_f64(),
            ..params()
        });
        clock.advance(ms(3_000));
        assert_eq!(
            camera.fire(),
            Ok(Capture {
                exposure_start: ms(3_000 + lag),
                exposure_end: ms(3_000 + lag + exposure),
                on_card: ms(3_000 + lag + exposure + write),
            }),
            "lag {lag}, exposure {exposure}, write {write}"
        );
    }
}

fn advance_to(clock: &VirtualClock, instant: Duration) {
    clock.advance(instant - clock.now());
}

fn not_ready(until: Duration, reason: Wait) -> Result<Capture, FireError> {
    Err(FireError::NotReady { until, reason })
}

#[test]
fn busy_and_flash_recycle_report_the_ready_instant() {
    // Without a flash the next shot waits for the previous exposure only.
    let (plain, clock) = camera(params());
    let end = plain.fire().expect("a new camera is ready").exposure_end;
    for instant in [ms(0), ms(20), ms(100), end - Duration::from_nanos(1)] {
        advance_to(&clock, instant);
        assert_eq!(plain.fire(), not_ready(end, Wait::Exposing), "{instant:?}");
    }
    advance_to(&clock, end);
    assert!(plain.fire().is_ok());

    // A recycle that outlasts the exposure is the later of the two waits.
    let (flashed, clock) = camera(CameraParams {
        flash_recycle_s: Some(2.0),
        ..params()
    });
    let ready = flashed
        .fire()
        .expect("a new camera is ready")
        .exposure_start
        + ms(2_000);
    for instant in [ms(0), ms(100), ms(150), ready - Duration::from_nanos(1)] {
        advance_to(&clock, instant);
        assert_eq!(
            flashed.fire(),
            not_ready(ready, Wait::FlashRecharging),
            "{instant:?}"
        );
    }
    advance_to(&clock, ready);
    assert!(flashed.fire().is_ok());

    // A recycle shorter than lag and exposure is hidden behind the exposure.
    let (quick, _) = camera(CameraParams {
        flash_recycle_s: Some(0.01),
        ..params()
    });
    let end = quick.fire().expect("a new camera is ready").exposure_end;
    assert_eq!(quick.fire(), not_ready(end, Wait::Exposing));

    // A camera does not fall asleep while its flash recharges.
    let (drowsy, clock) = camera(CameraParams {
        flash_recycle_s: Some(2.0),
        sleep_after_s: 0.5,
        ..params()
    });
    let ready = drowsy.fire().expect("a new camera is ready").exposure_start + ms(2_000);
    advance_to(&clock, ms(200));
    assert_eq!(drowsy.fire(), not_ready(ready, Wait::FlashRecharging));
    advance_to(&clock, ready);
    assert!(drowsy.fire().is_ok());
}

#[test]
fn full_buffer_waits_for_the_drain() {
    // Writes longer and shorter than the 100 ms exposure.
    for (buffer_shots, write) in [(1, 400), (3, 400), (1, 20), (3, 20)] {
        let (camera, clock) = camera(CameraParams {
            buffer_shots,
            write_s: ms(write).as_secs_f64(),
            ..params()
        });
        let mut landings: Vec<Duration> = Vec::new();
        let mut last_waits = Vec::new();
        for _ in 0..=buffer_shots {
            last_waits.clear();
            let shot = loop {
                match camera.fire() {
                    Ok(shot) => break shot,
                    Err(FireError::NotReady { until, reason }) => {
                        last_waits.push((reason, until));
                        advance_to(&clock, until);
                    }
                    Err(refused) => panic!("{refused:?}"),
                }
            };
            let previous = landings.last().copied().unwrap_or_default();
            assert_eq!(
                shot.on_card,
                shot.exposure_end.max(previous) + ms(write),
                "{buffer_shots} shots, {write} ms, landings {landings:?}"
            );
            landings.push(shot.on_card);
        }
        // Only a slow card or a one-shot buffer is still full after an exposure.
        let expected = if write > 100 || buffer_shots == 1 {
            (Wait::BufferFull, landings[0])
        } else {
            // Shot n ends its exposure at n times lag plus exposure.
            (Wait::Exposing, ms(150) * buffer_shots)
        };
        assert_eq!(last_waits, [expected], "{buffer_shots} shots, {write} ms");
    }
}

fn refused(refusal: Refusal) -> Result<Capture, FireError> {
    Err(FireError::Refused(refusal))
}

/// Fires once the running exposure is over.
fn fire_after_exposure(
    camera: &Camera<VirtualClock>,
    clock: &VirtualClock,
) -> Result<Capture, FireError> {
    let fired = camera.fire();
    if let Ok(shot) = fired {
        advance_to(clock, shot.exposure_end);
    }
    fired
}

#[test]
fn card_full_and_battery_empty_refuse() {
    // The card counts the shots that are still in the buffer.
    let (small_card, clock) = camera(CameraParams {
        card_shots: 3,
        write_s: 10.0,
        ..params()
    });
    for _ in 0..3 {
        assert!(fire_after_exposure(&small_card, &clock).is_ok());
    }
    assert_eq!(small_card.fire(), refused(Refusal::CardFull));
    clock.advance(ms(1_000_000));
    assert_eq!(small_card.fire(), refused(Refusal::CardFull));

    let (no_card, _) = camera(CameraParams {
        card_shots: 0,
        ..params()
    });
    assert_eq!(no_card.fire(), refused(Refusal::CardFull));

    // Less than one shot's drain is left.
    let (weak, clock) = camera(CameraParams {
        battery_capacity: 3.0,
        drain_per_shot: 2.0,
        ..params()
    });
    assert!(fire_after_exposure(&weak, &clock).is_ok());
    assert_eq!(weak.battery(), 1.0);
    assert_eq!(weak.fire(), refused(Refusal::BatteryEmpty));

    // Standing idle drains it to that level, and then to nothing.
    let (idle, clock) = camera(CameraParams {
        battery_capacity: 10.0,
        drain_per_shot: 2.0,
        drain_per_s_awake: 1.0,
        ..params()
    });
    clock.advance(ms(8_500));
    assert_eq!(idle.fire(), refused(Refusal::BatteryEmpty));
    assert_eq!(idle.battery(), 1.5);
    clock.advance(ms(5_000));
    assert_eq!(idle.battery(), 0.0);

    // An empty battery takes no shot, even one that would cost nothing.
    let (flat, _) = camera(CameraParams {
        battery_capacity: 0.0,
        ..params()
    });
    assert_eq!(flat.fire(), refused(Refusal::BatteryEmpty));
}

#[test]
fn sleep_after_idle_and_wake_on_fire() {
    let asleepy = CameraParams {
        battery_capacity: 1_000.0,
        drain_per_s_awake: 2.0,
        drain_per_s_asleep: 0.25,
        sleep_after_s: 10.0,
        ..params()
    };
    let charge = |camera: &Camera<VirtualClock>, expected: f64| {
        let level = camera.battery();
        assert!((level - expected).abs() < 1e-9, "{level}, not {expected}");
    };

    // The awake rate up to the sleep instant, the asleep rate after it.
    let (camera, clock) = camera(asleepy);
    advance_to(&clock, ms(4_000));
    charge(&camera, 992.0);
    advance_to(&clock, ms(20_000));
    charge(&camera, 1_000.0 - 20.0 - 2.5);

    let woken = ms(20_500);
    assert_eq!(camera.fire(), not_ready(woken, Wait::Asleep));
    advance_to(&clock, ms(20_200));
    assert_eq!(camera.fire(), not_ready(woken, Wait::Asleep));
    advance_to(&clock, woken);
    // Waking is charged at the awake rate.
    charge(&camera, 977.5 - 1.0);

    // Idle time counts from the landing, later than the exposure end.
    let landing = camera.fire().expect("awake").on_card;
    advance_to(&clock, landing + ms(9_999));
    let landing = camera.fire().expect("still awake").on_card;
    advance_to(&clock, landing + ms(10_001));
    assert_eq!(
        camera.fire(),
        not_ready(clock.now() + ms(500), Wait::Asleep)
    );

    // And from the wake end when no shot follows it.
    advance_to(&clock, clock.now() + ms(10_499));
    assert!(camera.fire().is_ok());

    // A camera that sleeps at once still shoots when it has woken.
    let (camera, clock) = self::camera(CameraParams {
        sleep_after_s: 0.0,
        ..params()
    });
    advance_to(&clock, ms(1_000));
    assert_eq!(camera.fire(), not_ready(ms(1_500), Wait::Asleep));
    advance_to(&clock, ms(1_500));
    assert!(camera.fire().is_ok());
}

#[test]
fn unrunnable_configuration_is_refused() {
    type Set = fn(&mut CameraParams, f64);
    let seconds: [(&str, Set); 6] = [
        ("shutter_lag_s", |p, v| p.shutter_lag_s = v),
        ("exposure_s", |p, v| p.exposure_s = v),
        ("flash_recycle_s", |p, v| p.flash_recycle_s = Some(v)),
        ("write_s", |p, v| p.write_s = v),
        ("sleep_after_s", |p, v| p.sleep_after_s = v),
        ("wake_s", |p, v| p.wake_s = v),
    ];
    let charges: [(&str, Set); 4] = [
        ("battery_capacity", |p, v| p.battery_capacity = v),
        ("drain_per_shot", |p, v| p.drain_per_shot = v),
        ("drain_per_s_awake", |p, v| p.drain_per_s_awake = v),
        ("drain_per_s_asleep", |p, v| p.drain_per_s_asleep = v),
    ];
    let refused_field = |params| {
        Camera::new(params, Arc::new(VirtualClock::new()))
            .err()
            .map(|error| error.field)
    };
    let cases = [
        (&seconds[..], &[-1.0, f64::NAN, f64::INFINITY, 1e30][..]),
        (&charges[..], &[-1.0, f64::NAN, f64::INFINITY][..]),
    ];
    for (fields, values) in cases {
        for &(field, set) in fields {
            for &value in values {
                let mut bad = params();
                set(&mut bad, value);
                assert_eq!(refused_field(bad), Some(field), "{field} = {value}");
            }
        }
    }
    let no_buffer = CameraParams {
        buffer_shots: 0,
        ..params()
    };
    assert_eq!(refused_field(no_buffer), Some("buffer_shots"));

    let runnable = CameraParams {
        write_s: 0.0,
        card_shots: 0,
        battery_capacity: 0.0,
        ..params()
    };
    assert_eq!(refused_field(runnable), None);
}

/// Every outcome a fire can have, from a camera without and one with a flash.
fn outcomes() -> Vec<Result<Capture, FireError>> {
    let mut outcomes = Vec::new();
    for flash_recycle_s in [None, Some(0.3)] {
        let (camera, clock) = camera(CameraParams {
            flash_recycle_s,
            buffer_shots: 2,
            card_shots: 3,
            drain_per_shot: 1.0,
            drain_per_s_awake: 0.1,
            drain_per_s_asleep: 1.0,
            sleep_after_s: 10.0,
            ..params()
        });
        // Milliseconds to let pass before each fire.
        for pause in [0, 0, 600, 0, 20_000, 500, 0, 200_000] {
            clock.advance(ms(pause));
            outcomes.push(camera.fire());
        }
    }
    outcomes
}

#[test]
fn virtual_clock_runs_are_deterministic() {
    let first = outcomes();
    assert_eq!(first, outcomes());
    assert!(first.iter().any(Result::is_ok));
    for reason in [
        Wait::Exposing,
        Wait::FlashRecharging,
        Wait::BufferFull,
        Wait::Asleep,
    ] {
        assert!(
            first.iter().any(|outcome| matches!(
                outcome,
                Err(FireError::NotReady { reason: met, .. }) if *met == reason
            )),
            "no {reason:?} in {first:?}"
        );
    }
    for refusal in [Refusal::CardFull, Refusal::BatteryEmpty] {
        assert!(
            first.contains(&Err(FireError::Refused(refusal))),
            "no {refusal:?} in {first:?}"
        );
    }
}
