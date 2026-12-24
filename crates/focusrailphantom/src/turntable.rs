// SPDX-License-Identifier: GPL-3.0-only
//! A stepper-motor turntable.

use std::error::Error;
use std::fmt;
use std::sync::Arc;

use serde::Deserialize;

use crate::ParamError;
use crate::clock::Clock;
use crate::rail::{Phase, Rail, RailError, RailFault, RailParams, Side};

#[cfg(test)]
mod tests;

/// What one turntable can do. Angles are in microdegrees.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TurntableParams {
    /// The angle of one microstep.
    pub step_udeg: i64,
    /// The speed a long move cruises at.
    pub top_speed_udeg_per_s: f64,
    /// Deceleration is the same.
    pub acceleration_udeg_per_s2: f64,
    /// The slack between motor and table after a change of direction.
    pub backlash_udeg: i64,
    /// The lowest angle the table turns to.
    pub low_limit_udeg: i64,
    /// The highest angle the table turns to. Upwards the motor runs past it by
    /// up to the backlash, so that the table gets there.
    pub high_limit_udeg: i64,
}

impl TurntableParams {
    /// Rejects the first value that no turntable can have.
    pub fn validate(&self) -> Result<(), ParamError> {
        self.as_rail().validate().map_err(|error| {
            let (field, reason) = match error.field {
                "step_nm" => ("step_udeg", error.reason),
                "top_speed_nm_per_s" => ("top_speed_udeg_per_s", error.reason),
                "acceleration_nm_per_s2" => ("acceleration_udeg_per_s2", error.reason),
                "backlash_nm" => ("backlash_udeg", error.reason),
                "low_stop_nm" => ("low_limit_udeg", "must be below the high limit"),
                "high_stop_nm" => (
                    "high_limit_udeg",
                    "must be at least one microstep above the low limit",
                ),
                _ => unreachable!("the settle values given to the rail are valid"),
            };
            ParamError { field, reason }
        })?;
        // The motor counts its whole travel, backlash included, in an `i64`.
        let travel = self
            .high_limit_udeg
            .checked_add(self.backlash_udeg)
            .and_then(|top| top.checked_sub(self.low_limit_udeg));
        match travel {
            Some(_) => Ok(()),
            None => Err(ParamError {
                field: "high_limit_udeg",
                reason: "plus the backlash, and the travel up to there, must fit in 64 bits",
            }),
        }
    }

    /// The rail that moves like this turntable, one nanometre for one
    /// microdegree, and that never swings.
    fn as_rail(&self) -> RailParams {
        RailParams {
            step_nm: self.step_udeg,
            top_speed_nm_per_s: self.top_speed_udeg_per_s,
            acceleration_nm_per_s2: self.acceleration_udeg_per_s2,
            backlash_nm: self.backlash_udeg,
            low_stop_nm: self.low_limit_udeg,
            high_stop_nm: self.high_limit_udeg,
            settle_amplitude_nm: 0.0,
            // Without an amplitude it has no effect, but it must be positive.
            settle_time_constant_s: 1.0,
        }
    }
}

/// Why a turntable refused or ended a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurntableError {
    /// The command needs power.
    PoweredOff,
    /// The counted position is unknown until [`Turntable::home`].
    NotHomed,
    /// Another move is running.
    Busy,
    /// The move was stopped on its way.
    Stopped,
    /// The target lies beyond a limit: the table is at it.
    Limit(Side),
    /// The turntable refused this one move, by
    /// [`RailFault::RefuseMove`](crate::rail::RailFault::RefuseMove).
    MoveRefused,
    /// The turntable answers no command, by
    /// [`RailFault::NoAnswer`](crate::rail::RailFault::NoAnswer).
    NoAnswer,
}

impl fmt::Display for TurntableError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::PoweredOff => "the turntable is powered off",
            Self::NotHomed => "the angle is unknown until the turntable is homed",
            Self::Busy => "the turntable is moving",
            Self::Stopped => "the turntable was stopped",
            Self::Limit(Side::Low) => "the turntable ran into its low limit",
            Self::Limit(Side::High) => "the turntable ran into its high limit",
            Self::MoveRefused => "the turntable refused the move",
            Self::NoAnswer => "the turntable does not answer",
        })
    }
}

impl Error for TurntableError {}

impl From<RailError> for TurntableError {
    fn from(error: RailError) -> Self {
        match error {
            RailError::PoweredOff => Self::PoweredOff,
            RailError::NotHomed => Self::NotHomed,
            RailError::Busy => Self::Busy,
            RailError::Stopped => Self::Stopped,
            RailError::EndStop(side) => Self::Limit(side),
            RailError::MoveRefused => Self::MoveRefused,
            RailError::NoAnswer => Self::NoAnswer,
        }
    }
}

/// The motor's motion at one instant.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Motion {
    /// Positive towards the high limit.
    pub velocity_udeg_per_s: f64,
    pub phase: Phase,
}

/// A simulated turntable on the clock `C`. It moves as a [`Rail`] does, with
/// angles for positions, and takes the same faults.
#[derive(Debug)]
pub struct Turntable<C> {
    rail: Rail<C>,
}

impl<C: Clock> Turntable<C> {
    /// A turntable that is powered, homed and at its low limit.
    pub fn new(params: TurntableParams, clock: Arc<C>) -> Result<Self, ParamError> {
        params.validate()?;
        let rail = Rail::new(params.as_rail(), clock)?;
        Ok(Self { rail })
    }

    /// The angle the turntable has counted to, unless the power has been off
    /// since it last knew it.
    pub fn counted_position_udeg(&self) -> Option<i64> {
        self.rail.counted_position_nm()
    }

    /// The angle of the table. It follows the motor only once the motor has
    /// taken up the backlash.
    pub fn table_udeg(&self) -> i64 {
        self.rail.carriage_nm()
    }

    /// The motor's velocity and phase at this instant.
    pub fn motion(&self) -> Motion {
        let motion = self.rail.motion();
        Motion {
            velocity_udeg_per_s: motion.velocity_nm_per_s,
            phase: motion.phase,
        }
    }

    /// Turns to the whole microstep nearest to `target_udeg`, and returns when
    /// the table is there.
    ///
    /// The first that applies is returned: [`TurntableError::NoAnswer`], then
    /// `PoweredOff`, `Busy`, `MoveRefused` (which clears that fault),
    /// `NotHomed`, success without motion on a stuck axis, and `Limit`.
    pub fn move_to(&self, target_udeg: i64) -> Result<(), TurntableError> {
        Ok(self.rail.move_to(target_udeg)?)
    }

    /// Drives to the low limit, after which the counted position is known again.
    /// Reasons against it are reported in the order of
    /// [`move_to`](Self::move_to), without
    /// [`NotHomed`](TurntableError::NotHomed).
    pub fn home(&self) -> Result<(), TurntableError> {
        Ok(self.rail.home()?)
    }

    /// Ends a running move after a deceleration ramp, from any thread. With no
    /// move running it does nothing. A turntable that does not answer keeps
    /// moving.
    pub fn stop(&self) -> Result<(), TurntableError> {
        Ok(self.rail.stop()?)
    }

    /// Cuts the power: a running move ends where the motor stands, and the
    /// counted position is lost.
    pub fn power_off(&self) -> Result<(), TurntableError> {
        Ok(self.rail.power_off()?)
    }

    /// Restores the power. The counted position stays unknown until
    /// [`home`](Self::home). On a powered turntable it changes nothing.
    pub fn power_on(&self) -> Result<(), TurntableError> {
        Ok(self.rail.power_on()?)
    }

    /// Whether the power is on.
    pub fn powered(&self) -> bool {
        self.rail.powered()
    }

    /// Sets `fault`, as [`Rail::set_fault`] does.
    pub fn set_fault(&self, fault: RailFault) {
        self.rail.set_fault(fault);
    }

    /// Clears `fault`; on a turntable without it, this changes nothing.
    pub fn clear_fault(&self, fault: RailFault) {
        self.rail.clear_fault(fault);
    }

    /// Whether `fault` is set.
    pub fn has_fault(&self, fault: RailFault) -> bool {
        self.rail.has_fault(fault)
    }
}
