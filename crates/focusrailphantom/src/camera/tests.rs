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
                focus_drifted: false,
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

/// A flash, a drain per shot and per second, and a short time to fall asleep.
fn draining() -> CameraParams {
    CameraParams {
        flash_recycle_s: Some(2.0),
        card_shots: 2,
        drain_per_shot: 1.0,
        drain_per_s_awake: 0.25,
        drain_per_s_asleep: 0.125,
        sleep_after_s: 10.0,
        ..params()
    }
}

/// Asserts that two cameras hold the same charge.
fn assert_same_charge(camera: &Camera<VirtualClock>, other: &Camera<VirtualClock>) {
    let (left, right) = (camera.battery(), other.battery());
    assert!((left - right).abs() < 1e-9, "{left} and {right}");
}

#[test]
fn a_misfire_takes_no_shot() {
    let (camera, clock) = camera(draining());
    let control = Camera::new(draining(), clock.clone()).expect("valid parameters");
    camera.set_fault(CameraFault::Misfire);
    assert_eq!(camera.fire(), Err(FireError::Misfire));
    assert_same_charge(&camera, &control);
    let shot = camera.fire();
    assert!(shot.is_ok(), "{shot:?}");
    assert_eq!(shot, control.fire());
    assert_same_charge(&camera, &control);
    // The card holds as many shots as without the misfire.
    clock.advance(ms(3_000));
    let shot = camera.fire();
    assert!(shot.is_ok(), "{shot:?}");
    assert_eq!(shot, control.fire());
    clock.advance(ms(3_000));
    assert_eq!(camera.fire(), refused(Refusal::CardFull));

    // A fire that is not ready leaves the fault set.
    let (camera, clock) = self::camera(draining());
    let ready = camera.fire().expect("a new camera is ready").exposure_start + ms(2_000);
    camera.set_fault(CameraFault::Misfire);
    assert_eq!(camera.fire(), not_ready(ready, Wait::FlashRecharging));
    advance_to(&clock, ready);
    assert_eq!(camera.fire(), Err(FireError::Misfire));
    assert!(camera.fire().is_ok());

    // Neither does one that wakes the camera.
    let (camera, clock) = self::camera(draining());
    camera.set_fault(CameraFault::Misfire);
    clock.advance(ms(20_000));
    assert_eq!(camera.fire(), not_ready(ms(20_500), Wait::Asleep));
    advance_to(&clock, ms(20_500));
    assert_eq!(camera.fire(), Err(FireError::Misfire));

    camera.set_fault(CameraFault::Misfire);
    camera.clear_fault(CameraFault::Misfire);
    assert!(camera.fire().is_ok());
    assert_eq!(
        FireError::Misfire.to_string(),
        "the trigger failed and no shot was taken"
    );
}

#[test]
fn a_camera_that_does_not_answer_refuses_every_fire() {
    let slow = CameraParams {
        buffer_shots: 1,
        write_s: 4.0,
        ..draining()
    };
    let (camera, clock) = camera(slow);
    let control = Camera::new(slow, clock.clone()).expect("valid parameters");
    assert_eq!(camera.fire(), control.fire());
    camera.set_fault(CameraFault::NoAnswer);
    // While it exposes, while the buffer is full, drained and asleep.
    for instant in [ms(0), ms(3_000), ms(5_000), ms(60_000)] {
        advance_to(&clock, instant);
        for _ in 0..2 {
            assert_eq!(camera.fire(), Err(FireError::NoAnswer), "{instant:?}");
        }
    }
    camera.clear_fault(CameraFault::NoAnswer);
    assert_same_charge(&camera, &control);
    let woken = not_ready(ms(60_500), Wait::Asleep);
    assert_eq!(camera.fire(), woken);
    assert_eq!(control.fire(), woken);
    advance_to(&clock, ms(60_500));
    let shot = camera.fire();
    assert!(shot.is_ok(), "{shot:?}");
    assert_eq!(shot, control.fire());
    assert_eq!(
        FireError::NoAnswer.to_string(),
        "the camera does not answer"
    );
}

#[test]
fn faults_combine_without_panic() {
    for chosen in 0..32_u8 {
        let [misfire, silent, flat, full, asleep] =
            [0, 1, 2, 3, 4].map(|bit| chosen & (1 << bit) != 0);
        let p = CameraParams {
            card_shots: if full { 0 } else { 2 },
            battery_capacity: if flat { 0.0 } else { 100.0 },
            ..draining()
        };
        let (camera, clock) = camera(p);
        if asleep {
            clock.advance(ms(20_000));
        }
        // Twice over, to the same end as once.
        for (fault, set) in [
            (CameraFault::Misfire, misfire),
            (CameraFault::NoAnswer, silent),
        ] {
            for _ in 0..2 {
                if set {
                    camera.set_fault(fault);
                } else {
                    camera.clear_fault(fault);
                }
            }
        }
        let reason = |outcome: Result<Capture, FireError>| match outcome {
            Ok(_) => "shot".to_owned(),
            Err(error) => error.to_string(),
        };
        let answered = if flat {
            "the battery is empty"
        } else if full {
            "the card is full"
        } else if asleep {
            "the camera is waking up; ready at 20.5s"
        } else if misfire {
            "the trigger failed and no shot was taken"
        } else {
            "shot"
        };
        if silent {
            assert_eq!(
                reason(camera.fire()),
                "the camera does not answer",
                "{chosen:05b}"
            );
            camera.clear_fault(CameraFault::NoAnswer);
        }
        assert_eq!(reason(camera.fire()), answered, "{chosen:05b}");
    }

    // A running exposure comes before the misfire.
    let (camera, _) = camera(params());
    let end = camera.fire().expect("a new camera is ready").exposure_end;
    camera.set_fault(CameraFault::Misfire);
    assert_eq!(camera.fire(), not_ready(end, Wait::Exposing));
}

#[test]
fn same_calls_with_faults_give_the_same_run() {
    let run = || {
        let (camera, clock) = camera(draining());
        // The fault to set or clear before a fire, and the time to pass.
        let steps = [
            (Some((CameraFault::Misfire, true)), 0),
            (None, 0),
            (None, 500),
            (Some((CameraFault::NoAnswer, true)), 3_000),
            (None, 20_000),
            (Some((CameraFault::NoAnswer, false)), 0),
            (None, 500),
            (Some((CameraFault::Misfire, true)), 3_000),
            (Some((CameraFault::Misfire, false)), 0),
        ];
        steps.map(|(switch, pause)| {
            clock.advance(ms(pause));
            match switch {
                Some((fault, true)) => camera.set_fault(fault),
                Some((fault, false)) => camera.clear_fault(fault),
                None => {}
            }
            (camera.fire(), camera.battery().to_bits())
        })
    };
    let first = run();
    assert_eq!(first, run());
    for reason in [FireError::Misfire, FireError::NoAnswer] {
        assert!(
            first.iter().any(|(outcome, _)| *outcome == Err(reason)),
            "no {reason:?} in {first:?}"
        );
    }
}

#[test]
fn status_reports_without_changing_the_camera() {
    let (camera, clock) = camera(CameraParams {
        buffer_shots: 2,
        card_shots: 10,
        battery_capacity: 1_000.0,
        drain_per_shot: 5.0,
        drain_per_s_awake: 2.0,
        sleep_after_s: 10.0,
        ..params()
    });
    // What the camera reports, the same when asked twice.
    let expect = |ready, asleep, battery: f64, card_free, buffered| {
        let status = camera.status();
        assert_eq!(camera.status(), status, "asking changes the answer");
        assert!(
            (status.battery - battery).abs() < 1e-9,
            "{status:?}, not {battery}"
        );
        assert_eq!(
            status,
            CameraStatus {
                ready,
                asleep,
                battery: status.battery,
                card_free,
                buffered,
            }
        );
    };

    expect(None, false, 1_000.0, 10, 0);
    camera.fire().expect("an empty camera");
    expect(Some((ms(150), Wait::Exposing)), false, 995.0, 9, 1);

    advance_to(&clock, ms(150));
    camera.fire().expect("exposed");
    advance_to(&clock, ms(300));
    expect(Some((ms(1_150), Wait::BufferFull)), false, 989.4, 8, 2);
    advance_to(&clock, ms(1_150));
    expect(None, false, 987.7, 8, 1);

    // The last shot lands at 2.15 s, so the camera sleeps after 12.15 s.
    advance_to(&clock, ms(12_150));
    expect(None, false, 965.7, 8, 0);
    advance_to(&clock, ms(12_151));
    expect(Some((ms(12_651), Wait::Asleep)), true, 965.7, 8, 0);
    // Asking woke nothing: the fire is the one that does.
    assert_eq!(camera.fire(), not_ready(ms(12_651), Wait::Asleep));
    expect(Some((ms(12_651), Wait::Asleep)), false, 965.7, 8, 0);
}

#[test]
fn battery_and_card_are_set_on_a_running_camera() {
    let (camera, clock) = camera(params());
    camera.fire().expect("a new camera is ready");
    // The shot in the buffer stays taken: no space is left, none is freed.
    camera.set_card_free(0);
    assert_eq!(camera.fire(), refused(Refusal::CardFull));
    let status = camera.status();
    assert_eq!((status.card_free, status.buffered), (0, 1));
    camera.set_card_free(2);
    assert_eq!(camera.status().card_free, 2);

    camera.set_battery(0.0);
    assert_eq!(camera.fire(), refused(Refusal::BatteryEmpty));
    camera.set_battery(40.0);
    assert_eq!(camera.battery(), 40.0);
    clock.advance(ms(3_000));
    assert!(camera.fire().is_ok());
    assert_eq!(camera.status().card_free, 1);

    // The one-shot fault is gone with the fire that reports it.
    clock.advance(ms(3_000));
    assert!(!camera.has_fault(CameraFault::Misfire));
    camera.set_fault(CameraFault::Misfire);
    assert!(camera.has_fault(CameraFault::Misfire));
    assert!(!camera.has_fault(CameraFault::NoAnswer));
    assert_eq!(camera.fire(), Err(FireError::Misfire));
    assert!(!camera.has_fault(CameraFault::Misfire));
}

/// Fires as soon as the camera lets it.
fn fire_when_ready(camera: &Camera<VirtualClock>, clock: &VirtualClock) -> Capture {
    loop {
        match camera.fire() {
            Ok(shot) => return shot,
            Err(FireError::NotReady { until, .. }) => advance_to(clock, until),
            Err(refused) => panic!("{refused:?}"),
        }
    }
}

fn exposed_for(shot: Capture) -> Duration {
    shot.exposure_end - shot.exposure_start
}

#[test]
fn every_listed_exposure_is_the_next_shots_exposure() {
    // A flash and a one-shot buffer behind a slow card.
    let (camera, clock) = camera(CameraParams {
        flash_recycle_s: Some(0.5),
        buffer_shots: 1,
        ..params()
    });
    camera.offer_exposures(&[0.001, 0.1, 2.0]).expect("a list");
    let offered = [ms(1), ms(100), ms(2_000)];
    assert_eq!(camera.offered_exposures(), offered);
    // Offering a list keeps the current time.
    assert_eq!(exposed_for(fire_when_ready(&camera, &clock)), ms(100));
    for time in [ms(2_000), ms(1), ms(100)] {
        assert_eq!(camera.set_exposure(time), Ok(()), "{time:?}");
        for _ in 0..2 {
            assert_eq!(exposed_for(fire_when_ready(&camera, &clock)), time);
        }
    }
}

#[test]
fn an_exposure_not_offered_is_refused_and_changes_nothing() {
    let (camera, clock) = camera(params());
    camera.offer_exposures(&[0.1, 2.0]).expect("a list");
    camera.set_exposure(ms(2_000)).expect("offered");
    let next_to_it = ms(100) + Duration::from_nanos(1);
    for time in [Duration::ZERO, next_to_it, ms(3_000), Duration::MAX] {
        let refused = ExposureNotOffered { time };
        assert_eq!(camera.set_exposure(time), Err(refused), "{time:?}");
        assert_eq!(
            refused.to_string(),
            format!("the camera offers no exposure time of {time:?}")
        );
    }
    assert_eq!(camera.offered_exposures(), [ms(100), ms(2_000)]);
    assert_eq!(exposed_for(fire_when_ready(&camera, &clock)), ms(2_000));
}

#[test]
fn an_exposure_set_during_a_running_exposure_leaves_its_end() {
    for (running, next) in [(ms(100), ms(2_000)), (ms(2_000), ms(100))] {
        let (camera, clock) = camera(params());
        camera.offer_exposures(&[0.1, 2.0]).expect("a list");
        camera.set_exposure(running).expect("offered");
        let end = camera.fire().expect("a new camera is ready").exposure_end;
        advance_to(&clock, ms(60));
        camera.set_exposure(next).expect("offered");
        assert_eq!(camera.status().ready, Some((end, Wait::Exposing)));
        assert_eq!(camera.fire(), not_ready(end, Wait::Exposing));
        advance_to(&clock, end);
        let shot = camera.fire().expect("ready when the exposure ends");
        assert_eq!(exposed_for(shot), next);
    }
}

#[test]
fn setting_an_exposure_neither_wakes_the_camera_nor_counts_as_activity() {
    let drowsy = CameraParams {
        sleep_after_s: 1.0,
        ..params()
    };
    let (camera, clock) = camera(drowsy);
    camera.offer_exposures(&[0.1, 0.2]).expect("a list");
    advance_to(&clock, ms(900));
    camera.set_exposure(ms(200)).expect("offered");
    advance_to(&clock, ms(1_001));
    assert!(camera.status().asleep);
    camera.set_exposure(ms(100)).expect("offered");
    assert!(camera.status().asleep);
    assert_eq!(camera.fire(), not_ready(ms(1_501), Wait::Asleep));

    // Nothing that stops a shot stops a set.
    camera.set_fault(CameraFault::NoAnswer);
    camera.set_battery(0.0);
    camera.set_card_free(0);
    assert_eq!(camera.set_exposure(ms(200)), Ok(()));
    camera.clear_fault(CameraFault::NoAnswer);
    camera.set_battery(100.0);
    camera.set_card_free(1);
    assert_eq!(exposed_for(fire_when_ready(&camera, &clock)), ms(200));
}

#[test]
fn a_camera_without_an_exposure_list_offers_only_its_start_time() {
    let (camera, clock) = camera(params());
    assert_eq!(camera.offered_exposures(), [ms(100)]);
    assert_eq!(camera.set_exposure(ms(100)), Ok(()));
    let time = ms(200);
    assert_eq!(camera.set_exposure(time), Err(ExposureNotOffered { time }));
    assert_eq!(exposed_for(fire_when_ready(&camera, &clock)), ms(100));
}

#[test]
fn an_exposure_list_no_camera_can_offer_is_refused() {
    const LIST: ParamError = ParamError {
        field: "offered_exposures_s",
        reason: "must list at least one exposure time, all positive and in ascending order",
    };
    const CURRENT: ParamError = ParamError {
        field: "exposure_s",
        reason: "must be one of the offered exposure times",
    };
    let (camera, _) = camera(params());
    camera.offer_exposures(&[0.1, 0.5]).expect("a list");
    let refusals: [(&[f64], ParamError); 12] = [
        (&[], LIST),
        (&[0.0, 0.1], LIST),
        (&[-1.0, 0.1], LIST),
        (&[f64::NAN, 0.1], LIST),
        (&[0.1, f64::INFINITY], LIST),
        // Rounds to no time at all.
        (&[1e-10, 0.1], LIST),
        // No `Duration` holds it.
        (&[0.1, 1e30], LIST),
        // Two times that round to one.
        (&[0.1, 0.1 + 1e-12], LIST),
        (&[0.2, 0.1], LIST),
        (&[0.1, 0.1], LIST),
        (&[0.2, 0.3], CURRENT),
        (&[0.05], CURRENT),
    ];
    for (list, error) in refusals {
        assert_eq!(camera.offer_exposures(list), Err(error), "{list:?}");
        assert_eq!(camera.offered_exposures(), [ms(100), ms(500)], "{list:?}");
    }
    // The current time is the one set last, not the one the camera started with.
    camera.set_exposure(ms(500)).expect("offered");
    assert_eq!(camera.offer_exposures(&[0.1]), Err(CURRENT));
    assert_eq!(camera.offer_exposures(&[0.5]), Ok(()));
    assert_eq!(camera.offered_exposures(), [ms(500)]);
}

#[test]
fn the_longest_exposure_does_not_overflow() {
    // The largest `f64` below 2^64, more seconds than are left after the lag.
    let longest = f64::from_bits(2f64.powi(64).to_bits() - 1);
    let (camera, clock) = camera(CameraParams {
        shutter_lag_s: 4_000.0,
        ..params()
    });
    camera.offer_exposures(&[0.1, longest]).expect("a list");
    let time = Duration::from_secs_f64(longest);
    assert_eq!(camera.set_exposure(time), Ok(()));
    let shot = camera.fire().expect("a new camera is ready");
    assert_eq!(shot.exposure_end, Duration::MAX);
    assert_eq!(shot.on_card, Duration::MAX);
    clock.advance(ms(1));
    assert_eq!(camera.fire(), not_ready(Duration::MAX, Wait::Exposing));
    assert_eq!(camera.status().ready, Some((Duration::MAX, Wait::Exposing)));
}

/// Whether each of `shots` shots, taken in turn, reports a drifted focus.
fn drifted(camera: &Camera<VirtualClock>, clock: &VirtualClock, shots: usize) -> Vec<bool> {
    (0..shots)
        .map(|_| fire_when_ready(camera, clock).focus_drifted)
        .collect()
}

#[test]
fn focus_drift_starts_at_the_chosen_shot() {
    for (from, expected) in [
        (None, [false; 4]),
        (Some(0), [false; 4]),
        (Some(1), [true; 4]),
        (Some(3), [false, false, true, true]),
    ] {
        let (camera, clock) = camera(params());
        if let Some(shot) = from {
            camera.set_focus_drift(shot);
        }
        assert_eq!(drifted(&camera, &clock, 4), expected, "from {from:?}");
    }

    // Set on a camera that has shot already, the number still counts from its
    // first shot.
    let (camera, clock) = camera(params());
    drifted(&camera, &clock, 3);
    camera.set_focus_drift(5);
    assert_eq!(drifted(&camera, &clock, 2), [false, true]);
    camera.set_focus_drift(0);
    assert_eq!(drifted(&camera, &clock, 1), [false]);
}

#[test]
fn a_misfire_does_not_count_towards_focus_drift() {
    let (camera, clock) = camera(params());
    camera.set_focus_drift(2);
    camera.set_fault(CameraFault::Misfire);
    assert_eq!(camera.fire(), Err(FireError::Misfire));
    assert_eq!(drifted(&camera, &clock, 2), [false, true]);
}

#[test]
fn setting_focus_drift_neither_wakes_the_camera_nor_counts_as_activity() {
    let (camera, clock) = camera(CameraParams {
        sleep_after_s: 1.0,
        ..params()
    });
    advance_to(&clock, ms(900));
    camera.set_focus_drift(1);
    advance_to(&clock, ms(1_001));
    assert!(camera.status().asleep);
    camera.set_focus_drift(2);
    assert!(camera.status().asleep);
    assert_eq!(camera.fire(), not_ready(ms(1_501), Wait::Asleep));
}
