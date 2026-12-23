// SPDX-License-Identifier: GPL-3.0-only

use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use super::*;
use crate::clock::{RealClock, VirtualClock};

/// 1 mm/s, 2 mm/s², 10 nm microsteps, travel from -1 µm to 100 mm.
fn params() -> RailParams {
    RailParams {
        step_nm: 10,
        top_speed_nm_per_s: 1e6,
        acceleration_nm_per_s2: 2e6,
        backlash_nm: 0,
        low_stop_nm: -1_000,
        high_stop_nm: 100_000_000,
        settle_amplitude_nm: 500.0,
        settle_time_constant_s: 0.2,
    }
}

fn rail(params: RailParams) -> (Rail<VirtualClock>, Arc<VirtualClock>) {
    let clock = Arc::new(VirtualClock::new());
    let rail = Rail::new(params, clock.clone()).expect("valid parameters");
    (rail, clock)
}

/// Time that stands where the test puts it, so that a move stays under way while
/// the test looks at it.
#[derive(Default)]
struct HeldClock(Mutex<Duration>);

impl HeldClock {
    fn set(&self, seconds: f64) {
        *self.0.lock().unwrap() = Duration::from_secs_f64(seconds);
    }
}

impl Clock for HeldClock {
    fn now(&self) -> Duration {
        *self.0.lock().unwrap()
    }

    fn wait_until<'a, T>(
        &self,
        guard: MutexGuard<'a, T>,
        wake: &Condvar,
        _deadline: Duration,
    ) -> MutexGuard<'a, T> {
        wake.wait_timeout(guard, Duration::from_millis(1))
            .unwrap()
            .0
    }
}

/// A rail on a [`HeldClock`] with a move under way, its clock and the move.
type UnderWay = (
    Arc<Rail<HeldClock>>,
    Arc<HeldClock>,
    JoinHandle<Result<(), RailError>>,
);

/// Starts a move to `target_nm` at time zero.
fn under_way(params: RailParams, target_nm: i64) -> UnderWay {
    let clock = Arc::new(HeldClock::default());
    let rail = Arc::new(Rail::new(params, clock.clone()).expect("valid parameters"));
    let handle = start(&rail, target_nm);
    (rail, clock, handle)
}

/// Starts a move and returns once it is under way.
fn start(rail: &Arc<Rail<HeldClock>>, target_nm: i64) -> JoinHandle<Result<(), RailError>> {
    let mover = rail.clone();
    let handle = thread::spawn(move || mover.move_to(target_nm));
    while rail.motion().phase == Phase::Idle {
        assert!(!handle.is_finished(), "the move ended before time passed");
        thread::yield_now();
    }
    handle
}

#[test]
fn move_duration_follows_the_velocity_profile() {
    let p = params();
    let (v, a) = (p.top_speed_nm_per_s, p.acceleration_nm_per_s2);
    // v²/a is 500 µm.
    for distance in [0, 10, 499_990, 500_000, 500_010, 5_000_000] {
        for direction in [1, -1] {
            let (rail, clock) = rail(RailParams {
                low_stop_nm: -10_000_000,
                ..p
            });
            // The fixture starts at the low stop.
            rail.move_to(0).unwrap();
            let before = clock.now();
            rail.move_to(direction * distance).unwrap();
            let took = (clock.now() - before).as_secs_f64();
            let d = distance as f64;
            let expected = if d >= v * v / a {
                d / v + v / a
            } else {
                2.0 * (d / a).sqrt()
            };
            assert!(
                (took - expected).abs() <= 1e-6,
                "{distance} nm: {took} s, expected {expected} s"
            );
            assert_eq!(rail.motion().phase, Phase::Idle);
            assert_eq!(rail.motion().velocity_nm_per_s, 0.0);
        }
    }

    // A triangle and a trapezoid, sampled across their whole duration.
    for (distance, total) in [(200_000, 0.632_455_532), (5_000_000, 5.5)] {
        let (rail, clock, handle) = under_way(p, p.low_stop_nm + distance);
        let samples = 500;
        let dt = total / f64::from(samples);
        let (mut last, mut peak) = (0.0, 0.0_f64);
        let mut phases = vec![];
        for i in 0..samples {
            clock.set(dt * f64::from(i));
            let motion = rail.motion();
            let speed = motion.velocity_nm_per_s;
            assert!((0.0..=v).contains(&speed), "speed {speed} at sample {i}");
            // The clock holds whole nanoseconds, so a step is exact to 1 ns.
            assert!(
                (speed - last).abs() <= a * (dt + 2e-9),
                "speed jumps from {last} to {speed} at sample {i}"
            );
            last = speed;
            peak = peak.max(speed);
            phases.push(motion.phase);
        }
        clock.set(total + 1e-6);
        assert_eq!(handle.join().unwrap(), Ok(()));
        assert!(last <= a * dt + 1e-3, "still at {last} at the end");
        phases.dedup();
        if (distance as f64) < v * v / a {
            assert!((peak - (distance as f64 * a).sqrt()).abs() <= a * dt);
            assert_eq!(phases, [Phase::Accelerating, Phase::Decelerating]);
        } else {
            assert_eq!(peak, v);
            assert_eq!(
                phases,
                [Phase::Accelerating, Phase::Cruising, Phase::Decelerating]
            );
        }
    }

    // Downward motion has a negative velocity.
    let (rail, clock, handle) = under_way(p, p.low_stop_nm + 5_000_000);
    clock.set(10.0);
    handle.join().unwrap().unwrap();
    let handle = start(&rail, 0);
    clock.set(11.0);
    assert_eq!(rail.motion().velocity_nm_per_s, -v);
    clock.set(30.0);
    handle.join().unwrap().unwrap();
}

/// The counted position and the carriage position.
fn positions<C: Clock>(rail: &Rail<C>) -> (Option<i64>, i64) {
    (rail.counted_position_nm(), rail.carriage_nm())
}

#[test]
fn backlash_is_taken_up_after_a_reversal() {
    // (target, carriage), from the low stop at -1000 nm with 35 nm of slack.
    let slack = [
        (0, -35),
        (500, 465),
        (200, 200),
        (100, 100),
        (120, 100),
        (200, 165),
        (180, 165),
        (100, 100),
    ];
    for backlash_nm in [0, 35] {
        let p = RailParams {
            backlash_nm,
            ..params()
        };
        let (rail, _) = rail(p);
        assert_eq!(positions(&rail), (Some(-1_000), -1_000));
        for (target, carriage) in slack {
            rail.move_to(target).unwrap();
            let carriage = if backlash_nm == 0 { target } else { carriage };
            assert_eq!(
                positions(&rail),
                (Some(target), carriage),
                "backlash {backlash_nm}, target {target}"
            );
        }
    }

    // During a move the carriage waits for the motor to take up the slack.
    let p = RailParams {
        backlash_nm: 35,
        ..params()
    };
    let (rail, clock, handle) = under_way(p, 0);
    // 16 nm and 100 nm into the acceleration ramp.
    for (seconds, expected) in [(0.004, (-990, -1_000)), (0.010, (-900, -935))] {
        clock.set(seconds);
        assert_eq!(positions(&rail), (Some(expected.0), expected.1));
    }
    clock.set(10.0);
    handle.join().unwrap().unwrap();
}

#[test]
fn end_stop_ends_a_move() {
    let high = Err(RailError::EndStop(Side::High));
    let low = Err(RailError::EndStop(Side::Low));
    // (step, counted and carriage at the low stop, then at the high stop), with
    // stops at -100 and 1000 nm and 20 nm of backlash. 7 nm puts both stops
    // between two microsteps.
    for (step_nm, bottom, top) in [(10, -100, (1_020, 1_000)), (7, -98, (1_015, 995))] {
        let (rail, _) = rail(RailParams {
            step_nm,
            backlash_nm: 20,
            low_stop_nm: -100,
            high_stop_nm: 1_000,
            ..params()
        });
        let at_top = (Some(top.0), top.1);
        let at_bottom = (Some(bottom), bottom);
        for beyond in [5_000, i64::MAX] {
            assert_eq!(rail.move_to(beyond), high, "step {step_nm}");
            assert_eq!(positions(&rail), at_top, "step {step_nm}");
            assert_eq!(rail.move_to(-beyond), low, "step {step_nm}");
            assert_eq!(positions(&rail), at_bottom, "step {step_nm}");
            assert_eq!(rail.move_by(beyond), high, "step {step_nm}");
            assert_eq!(positions(&rail), at_top, "step {step_nm}");
            assert_eq!(rail.move_by(-beyond), low, "step {step_nm}");
            assert_eq!(positions(&rail), at_bottom, "step {step_nm}");
        }
        assert_eq!(
            (&RailError::EndStop(Side::Low) as &dyn std::error::Error).to_string(),
            "the move ran into the low end stop"
        );
        // The last microstep inside a stop is an ordinary target.
        assert_eq!(rail.move_to(top.0), Ok(()));
        assert_eq!(rail.move_to(bottom), Ok(()));
        assert_eq!(rail.move_to(top.0 + step_nm), high);
        // Away from the stop again.
        assert_eq!(rail.move_to(500), Ok(()));
    }
}

#[test]
fn power_cut_loses_the_position_until_homing() {
    let p = RailParams {
        backlash_nm: 35,
        ..params()
    };
    let (rail, _) = rail(p);
    rail.move_to(5_000).unwrap();
    // Switching on what is on changes nothing.
    assert_eq!(rail.power_on(), Ok(()));
    assert_eq!(positions(&rail), (Some(5_000), 4_965));

    assert_eq!(rail.power_off(), Ok(()));
    let off = Err(RailError::PoweredOff);
    assert_eq!(rail.move_to(0), off);
    assert_eq!(rail.move_by(10), off);
    assert_eq!(rail.home(), off);
    assert_eq!(rail.power_off(), off);
    assert_eq!(rail.stop(), Ok(()));
    assert_eq!(positions(&rail), (None, 4_965));

    assert_eq!(rail.power_on(), Ok(()));
    assert_eq!(rail.move_to(0), Err(RailError::NotHomed));
    assert_eq!(positions(&rail), (None, 4_965));
    assert_eq!(rail.move_by(500), Ok(()));
    assert_eq!(positions(&rail), (None, 5_465));
    assert_eq!(rail.home(), Ok(()));
    assert_eq!(positions(&rail), (Some(-1_000), -1_000));
    assert_eq!(rail.move_to(200), Ok(()));

    // A low stop between two microsteps homes to the one inside it.
    let (rail, _) = self::rail(RailParams { step_nm: 7, ..p });
    rail.move_to(700).unwrap();
    rail.power_off().unwrap();
    rail.power_on().unwrap();
    assert_eq!(rail.home(), Ok(()));
    assert_eq!(positions(&rail), (Some(-994), -994));

    // A cut during a move: the motor stands where it was.
    let (rail, clock, handle) = under_way(p, 5_000_000);
    // Half a second of ramp (250 µm), then half a second at 1 mm/s.
    clock.set(1.0);
    let busy = Err(RailError::Busy);
    assert_eq!(rail.move_to(0), busy);
    assert_eq!(rail.move_by(10), busy);
    assert_eq!(rail.home(), busy);
    assert_eq!(positions(&rail), (Some(749_000), 748_965));
    assert_eq!(rail.power_off(), Ok(()));
    // Back on before the move's thread has looked: the move is still cut.
    assert_eq!(rail.power_on(), Ok(()));
    assert_eq!(handle.join().unwrap(), Err(RailError::PoweredOff));
    clock.set(30.0);
    assert_eq!(positions(&rail), (None, 748_965));
    assert_eq!(rail.motion().phase, Phase::Idle);
}

#[test]
fn settling_decays_after_a_move() {
    for (amplitude, tau) in [(500.0, 0.2), (80.0, 0.05)] {
        let (rail, clock) = rail(RailParams {
            settle_amplitude_nm: amplitude,
            settle_time_constant_s: tau,
            ..params()
        });
        let wait = |seconds| clock.advance(Duration::from_secs_f64(seconds));
        let close = |expected: f64| {
            let actual = rail.residual_amplitude_nm();
            assert!(
                (actual - expected).abs() <= 1e-6 * amplitude,
                "τ {tau}: {actual}, expected {expected}"
            );
        };
        assert_eq!(rail.residual_amplitude_nm(), 0.0);
        rail.move_to(5_000).unwrap();
        close(amplitude);
        wait(tau);
        close(amplitude * (-1.0_f64).exp());
        wait(2.0 * tau);
        close(amplitude * (-3.0_f64).exp());
        wait(tau * (amplitude.ln() - 3.0) + 0.001);
        assert!(rail.residual_amplitude_nm() < 1.0);
        // A move that goes nowhere shakes nothing.
        let faded = rail.residual_amplitude_nm();
        rail.move_to(5_000).unwrap();
        assert_eq!(rail.residual_amplitude_nm(), faded);
        rail.move_to(0).unwrap();
        close(amplitude);
    }
}

/// How late a loaded machine may come back from a wait on real time.
const LATE: Duration = Duration::from_secs(1);

/// A rail on real time: 1 mm/s reached in a tenth of a second.
fn real_rail() -> Arc<Rail<RealClock>> {
    let p = RailParams {
        acceleration_nm_per_s2: 1e7,
        ..params()
    };
    Arc::new(Rail::new(p, Arc::new(RealClock::new())).expect("valid parameters"))
}

#[test]
fn virtual_and_real_clocks_time_a_move() {
    let (rail, clock) = rail(RailParams {
        acceleration_nm_per_s2: 1e6,
        ..params()
    });
    let wall = Instant::now();
    rail.move_by(100_000_000).unwrap();
    // 100 mm at 1 mm/s, and one second of ramps.
    assert_eq!(clock.now(), Duration::from_secs(101));
    assert!(wall.elapsed() < Duration::from_secs(1));

    let rail = real_rail();
    let wall = Instant::now();
    rail.move_by(100_000).unwrap();
    let took = wall.elapsed();
    let profile = Duration::from_millis(200);
    assert!(
        took >= profile && took <= profile + LATE,
        "{took:?} for a {profile:?} move"
    );
}

#[test]
fn stop_ends_a_running_move() {
    let rail = real_rail();
    let mover = rail.clone();
    let handle = thread::spawn(move || mover.move_to(10_000_000));
    // At top speed, so that the stop takes the whole ramp.
    while rail.motion().phase != Phase::Cruising {
        assert!(!handle.is_finished(), "the move ended before it cruised");
        thread::sleep(Duration::from_millis(1));
    }
    let stopped = Instant::now();
    assert_eq!(rail.stop(), Ok(()));
    assert_eq!(handle.join().unwrap(), Err(RailError::Stopped));
    let ramp = Duration::from_millis(100);
    let took = stopped.elapsed();
    assert!(
        took >= ramp && took <= ramp + LATE,
        "{took:?} for a {ramp:?} ramp"
    );
    let reached = rail.counted_position_nm().unwrap();
    assert!(-1_000 < reached && reached < 10_000_000, "{reached}");
    assert_eq!(reached % 10, 0);

    // Where a stop ends, by the instant it lands in a 5.5 s move of 5 mm:
    // speeding up, cruising, already slowing down.
    let p = params();
    let target = p.low_stop_nm + 5_000_000;
    for (seconds, reached) in [(0.25, 124_000), (1.0, 999_000), (5.25, target)] {
        let (rail, clock, handle) = under_way(p, target);
        clock.set(seconds);
        let before = (positions(&rail), rail.motion().velocity_nm_per_s);
        assert_eq!(rail.stop(), Ok(()));
        assert_eq!(rail.stop(), Ok(()));
        // Neither the position nor the speed jumps.
        assert_eq!(
            (positions(&rail), rail.motion().velocity_nm_per_s),
            before,
            "stop at {seconds} s"
        );
        clock.set(10.0);
        assert_eq!(handle.join().unwrap(), Err(RailError::Stopped));
        assert_eq!(rail.counted_position_nm(), Some(reached));
    }

    // With no move running a stop changes nothing.
    let (rail, clock) = self::rail(p);
    rail.move_to(5_000).unwrap();
    clock.advance(Duration::from_millis(100));
    let before = (positions(&rail), rail.residual_amplitude_nm());
    assert_eq!(rail.stop(), Ok(()));
    assert_eq!((positions(&rail), rail.residual_amplitude_nm()), before);
    assert_eq!(rail.move_to(0), Ok(()));
}

#[test]
fn invalid_parameters_are_named() {
    type Spoil = fn(&mut RailParams);
    let cases: [(&str, Spoil); 21] = [
        ("step_nm", |p| p.step_nm = 0),
        ("step_nm", |p| p.step_nm = -1),
        ("top_speed_nm_per_s", |p| p.top_speed_nm_per_s = 0.0),
        ("top_speed_nm_per_s", |p| p.top_speed_nm_per_s = -1.0),
        ("top_speed_nm_per_s", |p| p.top_speed_nm_per_s = f64::NAN),
        ("top_speed_nm_per_s", |p| {
            p.top_speed_nm_per_s = f64::INFINITY
        }),
        ("acceleration_nm_per_s2", |p| p.acceleration_nm_per_s2 = 0.0),
        ("acceleration_nm_per_s2", |p| {
            p.acceleration_nm_per_s2 = -1.0
        }),
        ("acceleration_nm_per_s2", |p| {
            p.acceleration_nm_per_s2 = f64::NAN
        }),
        ("acceleration_nm_per_s2", |p| {
            p.acceleration_nm_per_s2 = f64::INFINITY
        }),
        ("backlash_nm", |p| p.backlash_nm = -1),
        ("low_stop_nm", |p| p.low_stop_nm = p.high_stop_nm),
        ("low_stop_nm", |p| p.low_stop_nm = i64::MAX),
        // Narrower than one microstep: no position to stand on.
        ("high_stop_nm", |p| p.high_stop_nm = p.low_stop_nm + 9),
        ("settle_amplitude_nm", |p| p.settle_amplitude_nm = -1.0),
        ("settle_amplitude_nm", |p| p.settle_amplitude_nm = f64::NAN),
        ("settle_amplitude_nm", |p| {
            p.settle_amplitude_nm = f64::INFINITY
        }),
        ("settle_time_constant_s", |p| p.settle_time_constant_s = 0.0),
        ("settle_time_constant_s", |p| {
            p.settle_time_constant_s = -1.0
        }),
        ("settle_time_constant_s", |p| {
            p.settle_time_constant_s = f64::NAN
        }),
        ("settle_time_constant_s", |p| {
            p.settle_time_constant_s = f64::INFINITY
        }),
    ];
    for (field, spoil) in cases {
        let mut p = params();
        spoil(&mut p);
        let error = Rail::new(p, Arc::new(VirtualClock::new())).expect_err(field);
        assert_eq!(error.field, field, "{p:?}");
        let message = (&error as &dyn std::error::Error).to_string();
        assert!(message.starts_with(field), "{message}");
    }

    // The smallest of everything that is allowed.
    rail(RailParams {
        step_nm: 10,
        backlash_nm: 0,
        low_stop_nm: 0,
        high_stop_nm: 10,
        settle_amplitude_nm: 0.0,
        ..params()
    });
}

#[test]
fn same_calls_give_the_same_run() {
    type Call = fn(&Rail<VirtualClock>) -> Result<(), RailError>;
    let calls: [Call; 9] = [
        |r| r.move_to(1_234_567),
        // A reversal.
        |r| r.move_by(-333),
        // Into an end stop.
        |r| r.move_to(i64::MAX),
        |r| r.power_off(),
        |r| r.move_by(10),
        |r| r.power_on(),
        |r| r.move_to(0),
        |r| r.home(),
        |r| r.move_to(77_777),
    ];
    let run = || {
        let (rail, clock) = rail(RailParams {
            step_nm: 7,
            backlash_nm: 45,
            ..params()
        });
        calls.map(|call| {
            let outcome = call(&rail);
            let ended = clock.now();
            clock.advance(Duration::from_millis(37));
            let settling = rail.residual_amplitude_nm().to_bits();
            (outcome, positions(&rail), ended, settling)
        })
    };
    assert_eq!(run(), run());
}

#[test]
fn target_rounds_to_nearest_microstep() {
    // (step, target, reached)
    let cases = [
        (1, 12_345, 12_345),
        (1, -12_345, -12_345),
        (7, 70, 70),
        (7, 73, 70),
        (7, 74, 77),
        (7, -73, -70),
        (7, -74, -77),
        (313, 1_000, 939),
        (313, 1_100, 1_252),
        (313, -1_000, -939),
        (313, -1_100, -1_252),
        (10, 25, 30),
        (10, -25, -30),
    ];
    for (step_nm, target, reached) in cases {
        let (rail, _) = rail(RailParams {
            step_nm,
            low_stop_nm: -100_000,
            ..params()
        });
        rail.move_to(target).unwrap();
        assert_eq!(
            rail.counted_position_nm(),
            Some(reached),
            "step {step_nm}, target {target}"
        );
        // A relative move rounds its distance the same way in both directions.
        rail.move_to(0).unwrap();
        rail.move_by(target).unwrap();
        assert_eq!(
            rail.counted_position_nm(),
            Some(reached),
            "step {step_nm}, delta {target}"
        );
    }
}

type Call = fn(&Rail<VirtualClock>) -> Result<(), RailError>;

/// Everything a caller can read off a rail at rest, and the time.
fn readings<C: Clock>(rail: &Rail<C>, clock: &C) -> (Option<i64>, i64, u64, Duration) {
    let (counted, carriage) = positions(rail);
    let settling = rail.residual_amplitude_nm().to_bits();
    (counted, carriage, settling, clock.now())
}

/// A rail of 7 nm steps that has just reversed: the carriage, at 4953 nm, is
/// behind the motor at 4977 nm.
fn reversed_rail() -> (Rail<VirtualClock>, Arc<VirtualClock>) {
    let (rail, clock) = rail(RailParams {
        step_nm: 7,
        backlash_nm: 45,
        ..params()
    });
    rail.move_to(5_000).unwrap();
    rail.move_by(-21).unwrap();
    clock.advance(Duration::from_millis(37));
    assert_eq!(positions(&rail), (Some(4_977), 4_953));
    (rail, clock)
}

#[test]
fn a_refused_move_leaves_the_rail_in_place() {
    // Each kind of move and the position it goes to.
    let cases: [(Call, i64); 3] = [
        (|r| r.move_to(700), 700),
        (|r| r.move_by(70), 5_047),
        (|r| r.home(), -994),
    ];
    for (call, reached) in cases {
        let (rail, clock) = reversed_rail();
        let before = readings(&rail, &*clock);
        rail.set_fault(RailFault::RefuseMove);
        assert_eq!(call(&rail), Err(RailError::MoveRefused), "{reached}");
        assert_eq!(readings(&rail, &*clock), before, "{reached}");
        assert_eq!(call(&rail), Ok(()), "{reached}");
        assert_eq!(rail.counted_position_nm(), Some(reached));

        let (rail, _) = reversed_rail();
        rail.set_fault(RailFault::RefuseMove);
        rail.clear_fault(RailFault::RefuseMove);
        assert_eq!(call(&rail), Ok(()), "{reached}, cleared");
        assert_eq!(rail.counted_position_nm(), Some(reached));
    }
    assert_eq!(
        RailError::MoveRefused.to_string(),
        "the rail refused the move"
    );
}

#[test]
fn a_stuck_axis_reports_success_without_moving() {
    let (rail, clock) = reversed_rail();
    rail.set_fault(RailFault::StuckAxis);
    let before = readings(&rail, &*clock);
    let moves: [Call; 4] = [
        |r| r.move_to(700),
        |r| r.move_to(i64::MAX),
        |r| r.move_by(70),
        |r| r.home(),
    ];
    for call in moves.into_iter().chain(moves) {
        assert_eq!(call(&rail), Ok(()));
        assert_eq!(readings(&rail, &*clock), before);
    }

    // A lost position stays lost.
    rail.power_off().unwrap();
    rail.power_on().unwrap();
    let before = readings(&rail, &*clock);
    assert_eq!(rail.move_by(70), Ok(()));
    assert_eq!(rail.home(), Ok(()));
    assert_eq!(readings(&rail, &*clock), before);
    assert_eq!(rail.counted_position_nm(), None);

    rail.clear_fault(RailFault::StuckAxis);
    assert_eq!(rail.home(), Ok(()));
    assert_eq!(rail.move_to(700), Ok(()));
    assert_eq!(rail.counted_position_nm(), Some(700));
}

#[test]
fn a_device_that_does_not_answer_refuses_every_call() {
    let p = RailParams {
        backlash_nm: 35,
        ..params()
    };
    let silent = Err(RailError::NoAnswer);
    let (rail, clock) = self::rail(p);
    rail.move_to(5_000).unwrap();
    rail.set_fault(RailFault::NoAnswer);
    let before = readings(&rail, &*clock);
    let calls: [Call; 4] = [
        |r| r.move_to(0),
        |r| r.move_by(10),
        |r| r.home(),
        |r| r.stop(),
    ];
    for call in calls.into_iter().chain(calls) {
        assert_eq!(call(&rail), silent);
    }
    assert_eq!(readings(&rail, &*clock), before);
    rail.clear_fault(RailFault::NoAnswer);
    assert_eq!(readings(&rail, &*clock), before);
    assert_eq!(rail.move_to(0), Ok(()));

    // The power switch acts as ever and does not end the silence.
    rail.set_fault(RailFault::NoAnswer);
    assert_eq!(rail.power_off(), Ok(()));
    assert_eq!(rail.power_off(), Err(RailError::PoweredOff));
    assert_eq!(rail.power_on(), Ok(()));
    assert_eq!(rail.home(), silent);
    rail.clear_fault(RailFault::NoAnswer);
    assert_eq!(rail.move_to(0), Err(RailError::NotHomed));

    // A move under way runs to its end, which the rail does not report.
    let (rail, clock, handle) = under_way(p, 5_000_000);
    clock.set(1.0);
    rail.set_fault(RailFault::NoAnswer);
    assert_eq!(rail.stop(), silent);
    clock.set(2.0);
    assert_eq!(rail.motion().phase, Phase::Cruising);
    clock.set(10.0);
    assert_eq!(handle.join().unwrap(), silent);
    assert_eq!(rail.counted_position_nm(), Some(5_000_000));

    // So does a homing, after which the position is known.
    rail.clear_fault(RailFault::NoAnswer);
    rail.power_off().unwrap();
    rail.power_on().unwrap();
    let homer = rail.clone();
    let handle = thread::spawn(move || homer.home());
    while rail.motion().phase == Phase::Idle {
        assert!(!handle.is_finished(), "the move ended before time passed");
        thread::yield_now();
    }
    rail.set_fault(RailFault::NoAnswer);
    clock.set(30.0);
    assert_eq!(handle.join().unwrap(), silent);
    assert_eq!(rail.counted_position_nm(), Some(-1_000));

    // A move that was stopped, or whose power is cut, reports the silence too.
    let (rail, clock, handle) = under_way(p, 5_000_000);
    clock.set(1.0);
    rail.stop().unwrap();
    rail.set_fault(RailFault::NoAnswer);
    clock.set(10.0);
    assert_eq!(handle.join().unwrap(), silent);

    let (rail, _, handle) = under_way(p, 5_000_000);
    rail.set_fault(RailFault::NoAnswer);
    rail.power_off().unwrap();
    assert_eq!(handle.join().unwrap(), silent);
}

#[test]
fn faults_combine_without_panic() {
    // Each move, whether it needs a known position, and what stands in its way
    // on a rail that has no fault.
    let moves: [(Call, bool, Result<(), RailError>); 5] = [
        (|r| r.move_to(700), true, Ok(())),
        (
            |r| r.move_to(i64::MAX),
            true,
            Err(RailError::EndStop(Side::High)),
        ),
        (|r| r.move_by(70), false, Ok(())),
        (
            |r| r.move_by(i64::MIN),
            false,
            Err(RailError::EndStop(Side::Low)),
        ),
        (|r| r.home(), false, Ok(())),
    ];
    let faults = [
        RailFault::RefuseMove,
        RailFault::StuckAxis,
        RailFault::NoAnswer,
    ];
    let states = [(true, true), (true, false), (false, false)];
    for chosen in 0..1_u8 << faults.len() {
        let [refuse, stuck, silent] = [0, 1, 2].map(|bit| chosen & (1 << bit) != 0);
        for (powered, homed) in states {
            let prepared = || {
                let (rail, _) = rail(params());
                if !homed {
                    rail.power_off().unwrap();
                }
                if powered {
                    rail.power_on().unwrap();
                }
                for (fault, set) in faults.into_iter().zip([refuse, stuck, silent]) {
                    // Twice over, to the same end as once.
                    for _ in 0..2 {
                        if set {
                            rail.set_fault(fault);
                        } else {
                            rail.clear_fault(fault);
                        }
                    }
                }
                rail
            };
            let case = format!("faults {chosen:03b}, powered {powered}, homed {homed}");
            for (index, (call, absolute, unhindered)) in moves.into_iter().enumerate() {
                let reason = |powered: bool| {
                    if !powered {
                        Err(RailError::PoweredOff)
                    } else if refuse {
                        Err(RailError::MoveRefused)
                    } else if absolute && !homed {
                        Err(RailError::NotHomed)
                    } else if stuck {
                        Ok(())
                    } else {
                        unhindered
                    }
                };
                let rail = prepared();
                let first = if silent {
                    Err(RailError::NoAnswer)
                } else {
                    reason(powered)
                };
                assert_eq!(call(&rail), first, "{case}, move {index}");
                // A call that did not get as far as the refusal leaves it set.
                if silent || !powered {
                    rail.clear_fault(RailFault::NoAnswer);
                    rail.power_on().unwrap();
                    assert_eq!(call(&rail), reason(true), "{case}, move {index}, again");
                }
            }
            let rail = prepared();
            let stopped = if silent {
                Err(RailError::NoAnswer)
            } else {
                Ok(())
            };
            assert_eq!(rail.stop(), stopped, "{case}");
            let cut = if powered {
                Ok(())
            } else {
                Err(RailError::PoweredOff)
            };
            assert_eq!(rail.power_off(), cut, "{case}");
            assert_eq!(rail.power_on(), Ok(()), "{case}");
        }
    }

    // A running move: silence comes before busy, busy before the refusal.
    let (rail, clock, handle) = under_way(params(), 5_000_000);
    rail.set_fault(RailFault::RefuseMove);
    rail.set_fault(RailFault::StuckAxis);
    assert_eq!(rail.move_to(0), Err(RailError::Busy));
    rail.set_fault(RailFault::NoAnswer);
    assert_eq!(rail.move_to(0), Err(RailError::NoAnswer));
    rail.clear_fault(RailFault::NoAnswer);
    clock.set(10.0);
    handle.join().unwrap().unwrap();
    assert_eq!(rail.move_to(0), Err(RailError::MoveRefused));
}

#[test]
fn same_calls_with_faults_give_the_same_run() {
    fn set(rail: &Rail<VirtualClock>, fault: RailFault) -> Result<(), RailError> {
        rail.set_fault(fault);
        Ok(())
    }
    fn clear(rail: &Rail<VirtualClock>, fault: RailFault) -> Result<(), RailError> {
        rail.clear_fault(fault);
        Ok(())
    }
    let calls: [Call; 14] = [
        |r| r.move_to(1_234_567),
        |r| set(r, RailFault::RefuseMove),
        |r| r.move_by(-333),
        |r| r.move_by(-333),
        |r| set(r, RailFault::StuckAxis),
        |r| r.move_to(i64::MAX),
        |r| clear(r, RailFault::StuckAxis),
        |r| set(r, RailFault::NoAnswer),
        |r| r.home(),
        |r| r.power_off(),
        |r| r.power_on(),
        |r| clear(r, RailFault::NoAnswer),
        |r| r.home(),
        |r| r.move_to(77_777),
    ];
    let run = || {
        let (rail, clock) = rail(RailParams {
            step_nm: 7,
            backlash_nm: 45,
            ..params()
        });
        calls.map(|call| {
            let outcome = call(&rail);
            clock.advance(Duration::from_millis(37));
            (outcome, readings(&rail, &*clock))
        })
    };
    let first = run();
    assert_eq!(first, run());
    for reason in [RailError::MoveRefused, RailError::NoAnswer] {
        assert!(
            first.iter().any(|(outcome, _)| *outcome == Err(reason)),
            "no {reason:?} in {first:?}"
        );
    }
}

#[test]
fn power_and_set_faults_can_be_read() {
    let (rail, _) = rail(params());
    assert!(rail.powered());
    rail.power_off().expect("a powered rail");
    assert!(!rail.powered());
    rail.power_on().expect("switching on");
    assert!(rail.powered());

    for fault in [
        RailFault::RefuseMove,
        RailFault::StuckAxis,
        RailFault::NoAnswer,
    ] {
        assert!(!rail.has_fault(fault), "{fault:?}");
        rail.set_fault(fault);
        assert!(rail.has_fault(fault), "{fault:?}");
        rail.clear_fault(fault);
        assert!(!rail.has_fault(fault), "{fault:?}");
    }
    // The one-shot fault is gone with the move that reports it.
    rail.set_fault(RailFault::RefuseMove);
    assert_eq!(rail.move_by(10), Err(RailError::MoveRefused));
    assert!(!rail.has_fault(RailFault::RefuseMove));
}

#[test]
fn a_rail_is_placed_without_a_move() {
    let (rail, clock) = reversed_rail();
    let now = clock.now();
    rail.power_off().unwrap();
    rail.power_on().unwrap();
    rail.set_fault(RailFault::RefuseMove);

    assert_eq!(rail.place(704), Ok(()));
    assert_eq!(positions(&rail), (Some(707), 707));
    assert_eq!(rail.residual_amplitude_nm(), 0.0);
    assert_eq!(clock.now(), now);
    // Placing is no move: the refusal still waits for one.
    assert!(rail.has_fault(RailFault::RefuseMove));

    // In the backlash above the high stop the carriage stays at the stop.
    assert_eq!(rail.place(100_000_040), Ok(()));
    assert_eq!(positions(&rail), (Some(100_000_040), 100_000_000));

    let before = readings(&rail, &*clock);
    assert_eq!(rail.place(i64::MIN), Err(RailError::EndStop(Side::Low)));
    assert_eq!(rail.place(i64::MAX), Err(RailError::EndStop(Side::High)));
    assert_eq!(readings(&rail, &*clock), before);
    rail.power_off().unwrap();
    assert_eq!(rail.place(0), Err(RailError::PoweredOff));
    rail.set_fault(RailFault::NoAnswer);
    assert_eq!(rail.place(0), Err(RailError::NoAnswer));
    assert_eq!(rail.carriage_nm(), before.1);

    let (rail, _, handle) = under_way(params(), 5_000_000);
    assert_eq!(rail.place(0), Err(RailError::Busy));
    rail.power_off().unwrap();
    assert_eq!(handle.join().unwrap(), Err(RailError::PoweredOff));
}
