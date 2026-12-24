// SPDX-License-Identifier: GPL-3.0-only

use std::sync::Arc;
use std::thread::{self, JoinHandle};

use super::*;
use crate::clock::{HeldClock, VirtualClock};

/// 90°/s, 180°/s², microsteps of 0.005°, limits at -30° and 60°.
fn params() -> TurntableParams {
    TurntableParams {
        step_udeg: 5_000,
        top_speed_udeg_per_s: 90e6,
        acceleration_udeg_per_s2: 180e6,
        backlash_udeg: 0,
        low_limit_udeg: -30_000_000,
        high_limit_udeg: 60_000_000,
    }
}

fn turntable(params: TurntableParams) -> (Turntable<VirtualClock>, Arc<VirtualClock>) {
    let clock = Arc::new(VirtualClock::new());
    let turntable = Turntable::new(params, clock.clone()).expect("valid parameters");
    (turntable, clock)
}

/// A turntable of [`params`] on a [`HeldClock`], and its clock.
fn held() -> (Arc<Turntable<HeldClock>>, Arc<HeldClock>) {
    let clock = Arc::new(HeldClock::default());
    let turntable = Turntable::new(params(), clock.clone()).expect("valid parameters");
    (Arc::new(turntable), clock)
}

/// Starts a move and returns once it is under way.
fn start(
    turntable: &Arc<Turntable<HeldClock>>,
    target_udeg: i64,
) -> JoinHandle<Result<(), TurntableError>> {
    let mover = turntable.clone();
    let handle = thread::spawn(move || mover.move_to(target_udeg));
    while turntable.motion().phase == Phase::Idle {
        assert!(!handle.is_finished(), "the move ended before time passed");
        thread::yield_now();
    }
    handle
}

/// The counted position and the table's angle.
fn angles<C: Clock>(turntable: &Turntable<C>) -> (Option<i64>, i64) {
    (turntable.counted_position_udeg(), turntable.table_udeg())
}

#[test]
fn moves_to_the_nearest_microstep_inside_its_limits() {
    for (low, high) in [
        (-30_000_000, 60_000_000),
        (0, 90_000_000),
        (20_000_000, 50_000_000),
    ] {
        let (turntable, _) = turntable(TurntableParams {
            low_limit_udeg: low,
            high_limit_udeg: high,
            ..params()
        });
        assert_eq!(angles(&turntable), (Some(low), low));
        let middle = low + (high - low) / 2;
        for target in [high, low + 5_000, middle, high - 5_000, low] {
            assert_eq!(turntable.move_to(target), Ok(()), "{target}");
            assert_eq!(angles(&turntable), (Some(target), target));
        }
    }

    // Between two microsteps: the nearest one, ties away from zero.
    let (turntable, _) = turntable(params());
    for (target, reached) in [
        (12_499, 10_000),
        (12_500, 15_000),
        (12_501, 15_000),
        (-12_499, -10_000),
        (-12_500, -15_000),
        (-12_501, -15_000),
    ] {
        assert_eq!(turntable.move_to(target), Ok(()), "{target}");
        assert_eq!(angles(&turntable), (Some(reached), reached), "{target}");
    }

    // With backlash the table follows only once the slack is taken up.
    let backlash = 40_000;
    let (turntable, _) = self::turntable(TurntableParams {
        backlash_udeg: backlash,
        ..params()
    });
    // (target, table): up from the low limit, down, then up again.
    for (target, table) in [
        (1_000_000, 1_000_000 - backlash),
        (500_000, 500_000),
        (520_000, 500_000),
        (800_000, 800_000 - backlash),
    ] {
        turntable.move_to(target).unwrap();
        assert_eq!(angles(&turntable), (Some(target), table), "{target}");
    }
}

#[test]
fn a_move_takes_its_ramp_and_cruise_time() {
    // v²/a is 45°: 20° turn round half way, 90° cruise.
    for (target, seconds) in [
        (-10_000_000, 2.0 * (20.0_f64 / 180.0).sqrt()),
        (60_000_000, 1.5),
    ] {
        let (turntable, clock) = turntable(params());
        turntable.move_to(target).unwrap();
        let took = clock.now().as_secs_f64();
        assert!(
            (took - seconds).abs() <= 1e-6,
            "to {target}: {took} s, expected {seconds} s"
        );
    }

    let motion = |velocity_udeg_per_s, phase| Motion {
        velocity_udeg_per_s,
        phase,
    };
    let (turntable, clock) = held();
    // Half a second of ramp, half a second at 90°/s, half a second of ramp.
    let up = start(&turntable, 60_000_000);
    for (seconds, expected) in [
        (0.25, motion(45e6, Phase::Accelerating)),
        (0.75, motion(90e6, Phase::Cruising)),
        (1.25, motion(45e6, Phase::Decelerating)),
    ] {
        clock.set(seconds);
        assert_eq!(turntable.motion(), expected, "at {seconds} s");
    }
    clock.set(2.0);
    up.join().unwrap().unwrap();
    assert_eq!(turntable.motion(), motion(0.0, Phase::Idle));

    // Towards the low limit the velocity is negative.
    let down = start(&turntable, -30_000_000);
    clock.set(2.75);
    assert_eq!(turntable.motion(), motion(-90e6, Phase::Cruising));
    clock.set(10.0);
    down.join().unwrap().unwrap();
}

#[test]
fn beyond_a_limit_it_stops_at_the_limit_and_names_the_side() {
    let (turntable, _) = turntable(params());
    for (target, side, limit) in [
        (60_005_000, Side::High, 60_000_000),
        (-30_005_000, Side::Low, -30_000_000),
        (i64::MAX, Side::High, 60_000_000),
        (i64::MIN, Side::Low, -30_000_000),
    ] {
        let refused = Err(TurntableError::Limit(side));
        assert_eq!(turntable.move_to(target), refused, "{target}");
        assert_eq!(angles(&turntable), (Some(limit), limit), "{target}");
    }

    // With backlash the motor runs on by the slack, and the table stops at the
    // limit.
    let (turntable, _) = self::turntable(TurntableParams {
        backlash_udeg: 40_000,
        ..params()
    });
    assert_eq!(
        turntable.move_to(90_000_000),
        Err(TurntableError::Limit(Side::High))
    );
    assert_eq!(angles(&turntable), (Some(60_040_000), 60_000_000));
}

#[test]
fn a_stop_ends_a_running_move() {
    let target = 60_000_000;
    // Speeding up, then cruising.
    for seconds in [0.25, 0.75] {
        let (turntable, clock) = held();
        let handle = start(&turntable, target);
        clock.set(seconds);
        assert_eq!(turntable.stop(), Ok(()));
        clock.set(10.0);
        assert_eq!(handle.join().unwrap(), Err(TurntableError::Stopped));
        let reached = turntable.counted_position_udeg().expect("homed");
        assert!(
            -30_000_000 < reached && reached < target,
            "stop at {seconds} s: {reached}"
        );
        assert_eq!(reached % 5_000, 0);
    }

    // With no move running a stop changes nothing.
    let (turntable, _) = turntable(params());
    assert_eq!(turntable.stop(), Ok(()));
    assert_eq!(angles(&turntable), (Some(-30_000_000), -30_000_000));
}

#[test]
fn refusals_name_the_turntable() {
    use TurntableError::{Busy, Limit, MoveRefused, NoAnswer, NotHomed, PoweredOff, Stopped};

    let bottom = (Some(-30_000_000), -30_000_000);
    let (turntable, _) = turntable(params());
    turntable.move_to(1_000_000).unwrap();
    assert_eq!(turntable.power_off(), Ok(()));
    assert!(!turntable.powered());
    assert_eq!(turntable.move_to(0), Err(PoweredOff));
    assert_eq!(turntable.home(), Err(PoweredOff));
    assert_eq!(turntable.power_off(), Err(PoweredOff));
    assert_eq!(turntable.power_on(), Ok(()));
    assert!(turntable.powered());
    assert_eq!(turntable.move_to(0), Err(NotHomed));
    assert_eq!(angles(&turntable), (None, 1_000_000));
    assert_eq!(turntable.home(), Ok(()));
    assert_eq!(angles(&turntable), bottom);

    turntable.set_fault(RailFault::RefuseMove);
    assert!(turntable.has_fault(RailFault::RefuseMove));
    assert_eq!(turntable.move_to(0), Err(MoveRefused));
    assert!(!turntable.has_fault(RailFault::RefuseMove));

    turntable.set_fault(RailFault::StuckAxis);
    assert_eq!(turntable.move_to(0), Ok(()));
    assert_eq!(angles(&turntable), bottom);
    turntable.clear_fault(RailFault::StuckAxis);

    turntable.set_fault(RailFault::NoAnswer);
    assert_eq!(turntable.move_to(0), Err(NoAnswer));
    assert_eq!(turntable.home(), Err(NoAnswer));
    assert_eq!(turntable.stop(), Err(NoAnswer));
    assert_eq!(angles(&turntable), bottom);
    turntable.clear_fault(RailFault::NoAnswer);
    assert_eq!(turntable.move_to(0), Ok(()));

    let (turntable, clock) = held();
    let handle = start(&turntable, 60_000_000);
    assert_eq!(turntable.move_to(0), Err(Busy));
    clock.set(10.0);
    handle.join().unwrap().unwrap();

    for (error, text) in [
        (PoweredOff, "the turntable is powered off"),
        (
            NotHomed,
            "the angle is unknown until the turntable is homed",
        ),
        (Busy, "the turntable is moving"),
        (Stopped, "the turntable was stopped"),
        (Limit(Side::Low), "the turntable ran into its low limit"),
        (Limit(Side::High), "the turntable ran into its high limit"),
        (MoveRefused, "the turntable refused the move"),
        (NoAnswer, "the turntable does not answer"),
    ] {
        assert_eq!((&error as &dyn std::error::Error).to_string(), text);
    }
}

#[test]
fn a_travel_beyond_64_bits_is_refused() {
    let wide = |low_limit_udeg, high_limit_udeg, backlash_udeg| TurntableParams {
        step_udeg: 1,
        low_limit_udeg,
        high_limit_udeg,
        backlash_udeg,
        ..params()
    };
    let (bottom, top) = (i64::MIN / 2, i64::MAX / 2);
    // Too wide by itself, by the backlash on top, and with the backlash past the
    // highest angle there is.
    for params in [
        wide(-5_000_000_000_000_000_000, 5_000_000_000_000_000_000, 0),
        wide(bottom, top, 1),
        wide(i64::MAX - 10, i64::MAX, 1),
    ] {
        let error = Turntable::new(params, Arc::new(VirtualClock::new()))
            .expect_err("a travel no counter holds");
        assert_eq!(error.field, "high_limit_udeg", "{params:?}");
    }

    // The widest travel there is: the farthest targets end at its limits.
    let (turntable, _) = turntable(wide(bottom, top, 0));
    for (target, side, limit) in [
        (i64::MAX, Side::High, top),
        (i64::MIN, Side::Low, bottom),
        (i64::MAX, Side::High, top),
    ] {
        let refused = Err(TurntableError::Limit(side));
        assert_eq!(turntable.move_to(target), refused, "{target}");
        assert_eq!(angles(&turntable), (Some(limit), limit), "{target}");
    }
}
