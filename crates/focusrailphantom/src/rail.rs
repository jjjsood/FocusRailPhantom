// SPDX-License-Identifier: GPL-3.0-only
//! A stepper-motor macro focus rail.

use std::error::Error;
use std::fmt;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use serde::Deserialize;

use crate::ParamError;
use crate::clock::Clock;

#[cfg(test)]
mod tests;

/// What one rail can do. Positions and distances are in nanometres.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RailParams {
    /// The distance of one microstep.
    pub step_nm: i64,
    /// The speed a long move cruises at.
    pub top_speed_nm_per_s: f64,
    /// Deceleration is the same.
    pub acceleration_nm_per_s2: f64,
    /// The slack between motor and carriage after a change of direction.
    pub backlash_nm: i64,
    /// The end stop at the low end of the carriage's travel.
    pub low_stop_nm: i64,
    /// The end stop at the high end of the carriage's travel.
    pub high_stop_nm: i64,
    /// The residual oscillation amplitude right after a move.
    pub settle_amplitude_nm: f64,
    /// The time in which that amplitude falls to 1/e.
    pub settle_time_constant_s: f64,
}

impl RailParams {
    /// Rejects the first value that no rail can have.
    pub fn validate(&self) -> Result<(), ParamError> {
        const POSITIVE: &str = "must be a positive number";
        let positive = |x: f64| x.is_finite() && x > 0.0;
        let checks = [
            ("step_nm", self.step_nm > 0, POSITIVE),
            (
                "top_speed_nm_per_s",
                positive(self.top_speed_nm_per_s),
                POSITIVE,
            ),
            (
                "acceleration_nm_per_s2",
                positive(self.acceleration_nm_per_s2),
                POSITIVE,
            ),
            ("backlash_nm", self.backlash_nm >= 0, "must not be negative"),
            (
                "low_stop_nm",
                self.low_stop_nm < self.high_stop_nm,
                "must be below the high end stop",
            ),
            (
                "high_stop_nm",
                self.high_stop_nm.saturating_sub(self.low_stop_nm) >= self.step_nm,
                "must be at least one microstep above the low end stop",
            ),
            (
                "settle_amplitude_nm",
                self.settle_amplitude_nm.is_finite() && self.settle_amplitude_nm >= 0.0,
                "must be a number that is not negative",
            ),
            (
                "settle_time_constant_s",
                positive(self.settle_time_constant_s),
                POSITIVE,
            ),
        ];
        match checks.into_iter().find(|&(_, holds, _)| !holds) {
            Some((field, _, reason)) => Err(ParamError { field, reason }),
            None => Ok(()),
        }
    }

    /// The first and last microstep that keep the carriage inside the end
    /// stops. Upwards the carriage trails the motor by the backlash.
    fn step_range(&self) -> (i64, i64) {
        let low = self.low_stop_nm.div_euclid(self.step_nm)
            + i64::from(self.low_stop_nm.rem_euclid(self.step_nm) != 0);
        let high = self
            .high_stop_nm
            .saturating_add(self.backlash_nm)
            .div_euclid(self.step_nm);
        (low, high)
    }
}

/// Why a rail refused or ended a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RailError {
    /// The command needs power.
    PoweredOff,
    /// The counted position is unknown until [`Rail::home`].
    NotHomed,
    /// Another move is running.
    Busy,
    /// The move was stopped on its way.
    Stopped,
    /// The target lies beyond an end stop: the carriage is at it.
    EndStop(Side),
    /// The rail refused this one move, by [`RailFault::RefuseMove`].
    MoveRefused,
    /// The rail answers no command, by [`RailFault::NoAnswer`].
    NoAnswer,
}

impl fmt::Display for RailError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::PoweredOff => "the rail is powered off",
            Self::NotHomed => "the position is unknown until the rail is homed",
            Self::Busy => "the rail is moving",
            Self::Stopped => "the move was stopped",
            Self::EndStop(Side::Low) => "the move ran into the low end stop",
            Self::EndStop(Side::High) => "the move ran into the high end stop",
            Self::MoveRefused => "the rail refused the move",
            Self::NoAnswer => "the rail does not answer",
        })
    }
}

impl Error for RailError {}

/// One end of the travel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Low,
    High,
}

/// A failure that a caller sets on a rail and clears again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RailFault {
    /// The next move is refused and nothing moves; the fault then clears itself.
    RefuseMove,
    /// Every move reports success and nothing moves, until the fault is cleared.
    StuckAxis,
    /// Every move and stop reports [`RailError::NoAnswer`], until the fault is
    /// cleared. The power switch works as before and does not clear it.
    NoAnswer,
}

/// What the motor is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Accelerating,
    Cruising,
    Decelerating,
}

/// The motor's motion at one instant.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Motion {
    /// Positive towards the high end stop.
    pub velocity_nm_per_s: f64,
    pub phase: Phase,
}

/// The motor's motion over one move, as a function of time.
#[derive(Debug, Clone, Copy)]
struct Profile {
    start: Duration,
    end: Duration,
    from_steps: i64,
    /// Signed: negative is downwards.
    steps: i64,
    distance_nm: f64,
    ramp_s: f64,
    cruise_s: f64,
    stopped: bool,
}

impl Profile {
    fn new(params: &RailParams, start: Duration, from_steps: i64, steps: i64) -> Self {
        let distance = steps.unsigned_abs() as f64 * params.step_nm as f64;
        let (v, a) = (params.top_speed_nm_per_s, params.acceleration_nm_per_s2);
        // Too short a move to reach the top speed turns round half way.
        let (ramp_s, cruise_s) = if distance >= v * v / a {
            (v / a, (distance - v * v / a) / v)
        } else {
            ((distance / a).sqrt(), 0.0)
        };
        let length = Duration::try_from_secs_f64(2.0 * ramp_s + cruise_s).unwrap_or(Duration::MAX);
        Self {
            start,
            end: start.saturating_add(length),
            from_steps,
            steps,
            distance_nm: distance,
            ramp_s,
            cruise_s,
            stopped: false,
        }
    }

    /// The same move cut short by a stop at `now`: it brakes from there, to the
    /// next whole microstep and never past the target.
    fn stopped_at(&self, params: &RailParams, now: Duration) -> Self {
        let a = params.acceleration_nm_per_s2;
        let (x, speed, _) = self.at(a, now);
        let braked = ((x + speed * speed / (2.0 * a)) / params.step_nm as f64).ceil();
        let steps = (braked as u64).min(self.steps.unsigned_abs()) as i64;
        let steps = self.steps.signum() * steps;
        Self {
            stopped: true,
            ..Self::new(params, self.start, self.from_steps, steps)
        }
    }

    /// The distance covered, the speed and the phase at `now`.
    fn at(&self, acceleration: f64, now: Duration) -> (f64, f64, Phase) {
        if now >= self.end {
            return (self.distance_nm, 0.0, Phase::Idle);
        }
        let t = now.saturating_sub(self.start).as_secs_f64();
        let (ramp, cruise, a) = (self.ramp_s, self.cruise_s, acceleration);
        let peak = a * ramp;
        if t < ramp {
            (a * t * t / 2.0, a * t, Phase::Accelerating)
        } else if t < ramp + cruise {
            let x = a * ramp * ramp / 2.0 + peak * (t - ramp);
            (x, peak, Phase::Cruising)
        } else {
            let left = (2.0 * ramp + cruise - t).max(0.0);
            let x = self.distance_nm - a * left * left / 2.0;
            (x, a * left, Phase::Decelerating)
        }
    }
}

#[derive(Debug)]
struct State {
    /// Where the motor stood when the running move began, or stands now.
    motor_steps: i64,
    /// The carriage at that same instant.
    carriage_nm: i64,
    active: Option<Profile>,
    powered: bool,
    /// Whether the counted position is known.
    homed: bool,
    /// Tells a move that the power went while it waited.
    power_cuts: u64,
    /// When the motor last came to a halt.
    halted: Option<Duration>,
    refuse_move: bool,
    stuck_axis: bool,
    no_answer: bool,
}

impl State {
    fn fault(&mut self, fault: RailFault) -> &mut bool {
        match fault {
            RailFault::RefuseMove => &mut self.refuse_move,
            RailFault::StuckAxis => &mut self.stuck_axis,
            RailFault::NoAnswer => &mut self.no_answer,
        }
    }

    /// `otherwise`, unless the rail does not answer.
    fn reason(&self, otherwise: RailError) -> RailError {
        if self.no_answer {
            RailError::NoAnswer
        } else {
            otherwise
        }
    }
}

/// A simulated macro focus rail on the clock `C`.
#[derive(Debug)]
pub struct Rail<C> {
    params: RailParams,
    clock: Arc<C>,
    state: Mutex<State>,
    wake: Condvar,
}

impl<C: Clock> Rail<C> {
    /// A rail that is powered, homed and at its low end stop.
    pub fn new(params: RailParams, clock: Arc<C>) -> Result<Self, ParamError> {
        params.validate()?;
        let (low_step, _) = params.step_range();
        Ok(Self {
            params,
            clock,
            state: Mutex::new(State {
                motor_steps: low_step,
                carriage_nm: low_step * params.step_nm,
                active: None,
                powered: true,
                homed: true,
                power_cuts: 0,
                halted: None,
                refuse_move: false,
                stuck_axis: false,
                no_answer: false,
            }),
            wake: Condvar::new(),
        })
    }

    /// The position the rail has counted to, unless the power has been off
    /// since it last knew it.
    pub fn counted_position_nm(&self) -> Option<i64> {
        let state = self.lock();
        state
            .homed
            .then(|| self.motor_steps(&state) * self.params.step_nm)
    }

    /// Where the carriage is. It follows the motor only once the motor has
    /// taken up the backlash.
    pub fn carriage_nm(&self) -> i64 {
        let state = self.lock();
        self.carriage_behind(&state, self.motor_steps(&state))
    }

    /// The motor's velocity and phase at this instant.
    pub fn motion(&self) -> Motion {
        let state = self.lock();
        let (velocity, phase) = state.active.map_or((0.0, Phase::Idle), |p| {
            let (_, speed, phase) = p.at(self.params.acceleration_nm_per_s2, self.clock.now());
            (speed * p.steps.signum() as f64, phase)
        });
        Motion {
            velocity_nm_per_s: velocity,
            phase,
        }
    }

    /// How far the carriage still swings at this instant after its last move.
    pub fn residual_amplitude_nm(&self) -> f64 {
        self.lock().halted.map_or(0.0, |halted| {
            let since = self.clock.now().saturating_sub(halted).as_secs_f64();
            self.params.settle_amplitude_nm * (-since / self.params.settle_time_constant_s).exp()
        })
    }

    /// Moves to the whole microstep nearest to `target_nm`, and returns when the
    /// rail is there.
    ///
    /// The first that applies is returned: [`RailError::NoAnswer`], then
    /// `PoweredOff`, `Busy`, `MoveRefused` (which clears that fault),
    /// `NotHomed`, success without motion on a stuck axis, and `EndStop`.
    pub fn move_to(&self, target_nm: i64) -> Result<(), RailError> {
        let state = self.idle()?;
        if !state.homed {
            return Err(RailError::NotHomed);
        }
        self.travel(state, nearest_step(target_nm, self.params.step_nm))
    }

    /// Moves by the whole number of microsteps nearest to `delta_nm`. Reasons
    /// against it are reported in the order of [`move_to`](Self::move_to),
    /// without [`NotHomed`](RailError::NotHomed).
    pub fn move_by(&self, delta_nm: i64) -> Result<(), RailError> {
        let state = self.idle()?;
        let delta = nearest_step(delta_nm, self.params.step_nm);
        let target = state.motor_steps.saturating_add(delta);
        self.travel(state, target)
    }

    /// Puts the carriage and the counted position at the whole microstep
    /// nearest to `position_nm`, as if the rail had been left standing there:
    /// nothing moves, no time passes, and no swing is left. Above the high end
    /// stop, within the backlash, the carriage stays at the stop.
    ///
    /// The first that applies is returned, and then nothing changes:
    /// [`RailError::NoAnswer`], then `PoweredOff`, `Busy`, and `EndStop` outside
    /// the travel.
    pub fn place(&self, position_nm: i64) -> Result<(), RailError> {
        let mut state = self.ready()?;
        let steps = nearest_step(position_nm, self.params.step_nm);
        let (low, high) = self.params.step_range();
        if steps < low {
            return Err(RailError::EndStop(Side::Low));
        }
        if steps > high {
            return Err(RailError::EndStop(Side::High));
        }
        state.motor_steps = steps;
        state.carriage_nm = (steps * self.params.step_nm).min(self.params.high_stop_nm);
        state.homed = true;
        state.halted = None;
        Ok(())
    }

    /// Drives to the low end stop, after which the counted position is known
    /// again. Reasons against it are reported in the order of
    /// [`move_to`](Self::move_to), without [`NotHomed`](RailError::NotHomed).
    pub fn home(&self) -> Result<(), RailError> {
        let state = self.idle()?;
        if state.stuck_axis {
            return Ok(());
        }
        let (low, _) = self.params.step_range();
        let mut state = self.run(state, low)?;
        state.homed = true;
        if state.no_answer {
            return Err(RailError::NoAnswer);
        }
        Ok(())
    }

    /// Ends a running move after a deceleration ramp, from any thread. With no
    /// move running it does nothing. A rail that does not answer keeps moving.
    pub fn stop(&self) -> Result<(), RailError> {
        let mut state = self.lock();
        if state.no_answer {
            return Err(RailError::NoAnswer);
        }
        let now = self.clock.now();
        if let Some(profile) = state.active.filter(|p| now < p.end) {
            state.active = Some(profile.stopped_at(&self.params, now));
            self.wake.notify_all();
        }
        Ok(())
    }

    /// Cuts the power: a running move ends where the motor stands, and the
    /// counted position is lost.
    pub fn power_off(&self) -> Result<(), RailError> {
        let mut state = self.lock();
        if !state.powered {
            return Err(RailError::PoweredOff);
        }
        if state.active.is_some() {
            let steps = self.motor_steps(&state);
            self.halt_at(&mut state, steps, self.clock.now());
        }
        state.powered = false;
        state.homed = false;
        state.power_cuts += 1;
        self.wake.notify_all();
        Ok(())
    }

    /// Restores the power. The counted position stays unknown until
    /// [`home`](Self::home). On a powered rail it changes nothing.
    pub fn power_on(&self) -> Result<(), RailError> {
        self.lock().powered = true;
        Ok(())
    }

    /// Sets `fault`; on a rail that has it already, this changes nothing. A move
    /// that is under way when [`NoAnswer`](RailFault::NoAnswer) is set runs to
    /// its end, and its call returns [`RailError::NoAnswer`] if the fault is
    /// still set then.
    pub fn set_fault(&self, fault: RailFault) {
        *self.lock().fault(fault) = true;
    }

    /// Clears `fault`; on a rail without it, this changes nothing.
    pub fn clear_fault(&self, fault: RailFault) {
        *self.lock().fault(fault) = false;
    }

    /// Whether `fault` is set.
    pub fn has_fault(&self, fault: RailFault) -> bool {
        *self.lock().fault(fault)
    }

    /// Whether the power is on.
    pub fn powered(&self) -> bool {
        self.lock().powered
    }

    /// The state of a rail that answers, has power and stands.
    fn ready(&self) -> Result<MutexGuard<'_, State>, RailError> {
        let state = self.lock();
        if state.no_answer {
            Err(RailError::NoAnswer)
        } else if !state.powered {
            Err(RailError::PoweredOff)
        } else if state.active.is_some() {
            Err(RailError::Busy)
        } else {
            Ok(state)
        }
    }

    /// The state of a rail that can take a move.
    fn idle(&self) -> Result<MutexGuard<'_, State>, RailError> {
        let mut state = self.ready()?;
        if std::mem::take(&mut state.refuse_move) {
            Err(RailError::MoveRefused)
        } else {
            Ok(state)
        }
    }

    /// Ends the running move with the motor at `motor_steps` at the time `at`.
    fn halt_at(&self, state: &mut State, motor_steps: i64, at: Duration) {
        if motor_steps != state.motor_steps {
            state.halted = Some(at);
        }
        state.carriage_nm = self.carriage_behind(state, motor_steps);
        state.motor_steps = motor_steps;
        state.active = None;
    }

    /// Takes the motor to `target_steps`, or as far as the end stops allow. A
    /// stuck axis stays where it is.
    fn travel(&self, state: MutexGuard<'_, State>, target_steps: i64) -> Result<(), RailError> {
        if state.stuck_axis {
            return Ok(());
        }
        let (low, high) = self.params.step_range();
        let cut = if target_steps < low {
            Some(Side::Low)
        } else if target_steps > high {
            Some(Side::High)
        } else {
            None
        };
        let state = self.run(state, target_steps.clamp(low, high))?;
        if state.no_answer {
            return Err(RailError::NoAnswer);
        }
        cut.map_or(Ok(()), |side| Err(RailError::EndStop(side)))
    }

    /// Takes the motor to `target_steps`, blocking on the clock.
    fn run<'a>(
        &'a self,
        mut state: MutexGuard<'a, State>,
        target_steps: i64,
    ) -> Result<MutexGuard<'a, State>, RailError> {
        let cuts = state.power_cuts;
        let profile = Profile::new(
            &self.params,
            self.clock.now(),
            state.motor_steps,
            target_steps - state.motor_steps,
        );
        state.active = Some(profile);
        loop {
            // A stop replaces the profile while this thread waits.
            let profile = state.active.expect("only a power cut takes the move away");
            if self.clock.now() >= profile.end {
                self.halt_at(&mut state, profile.from_steps + profile.steps, profile.end);
                return if profile.stopped {
                    Err(state.reason(RailError::Stopped))
                } else {
                    Ok(state)
                };
            }
            state = self.clock.wait_until(state, &self.wake, profile.end);
            if state.power_cuts != cuts {
                return Err(state.reason(RailError::PoweredOff));
            }
        }
    }

    /// The carriage once the motor stands at `motor_steps`: it moves only when
    /// the motor pushes or pulls it, anywhere from the motor to the backlash
    /// below it.
    fn carriage_behind(&self, state: &State, motor_steps: i64) -> i64 {
        let motor = motor_steps * self.params.step_nm;
        state
            .carriage_nm
            .clamp(motor.saturating_sub(self.params.backlash_nm), motor)
    }

    /// The whole microsteps the motor has taken by this instant.
    fn motor_steps(&self, state: &State) -> i64 {
        state.active.map_or(state.motor_steps, |p| {
            let (x, _, phase) = p.at(self.params.acceleration_nm_per_s2, self.clock.now());
            let whole = p.steps.unsigned_abs() as i64;
            let taken = if phase == Phase::Idle {
                whole
            } else {
                ((x / self.params.step_nm as f64) as i64).min(whole)
            };
            p.from_steps + p.steps.signum() * taken
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .expect("no holder of the rail state panics")
    }
}

/// The number of microsteps nearest to `nm`, ties away from zero.
fn nearest_step(nm: i64, step_nm: i64) -> i64 {
    let rest = nm % step_nm;
    let away = rest.unsigned_abs() * 2 >= step_nm.unsigned_abs();
    nm / step_nm + if away { nm.signum() } else { 0 }
}
