// SPDX-License-Identifier: GPL-3.0-only
//! One rail and one camera on the real clock, shared between threads.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::thread;
use std::time::Duration;

use focusrailphantom::ParamError;
use focusrailphantom::camera::{Camera, CameraStatus, FireError};
use focusrailphantom::clock::{Clock, RealClock};
use focusrailphantom::image::Shot;
use focusrailphantom::rail::{Phase, Rail, RailError};

use crate::run::{Device, png_bytes};

/// Why the session refused a request. A rail refusal of
/// [`Busy`](RailError::Busy) is also what a reset gets during a move.
#[derive(Debug)]
pub(crate) enum Refusal {
    Rail(RailError),
    Fire(FireError),
    UnknownShot(u64),
    /// The image model cannot make this shot's photo.
    NoPhoto(String),
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rail(error) => error.fmt(f),
            Self::Fire(error) => error.fmt(f),
            Self::UnknownShot(number) => write!(f, "there is no shot {number}"),
            Self::NoPhoto(reason) => f.write_str(reason),
        }
    }
}

/// What a reset replaces.
struct Models {
    clock: Arc<RealClock>,
    rail: Rail<RealClock>,
    camera: Camera<RealClock>,
    /// The shot numbered `n` is at `n - 1`.
    shots: Mutex<Vec<Shot>>,
}

impl Models {
    fn new(device: &Device) -> Result<Self, ParamError> {
        let clock = Arc::new(RealClock::new());
        let (rail, camera) = device.build(Arc::clone(&clock))?;
        Ok(Self {
            clock,
            rail,
            camera,
            shots: Mutex::new(Vec::new()),
        })
    }

    fn shots(&self) -> MutexGuard<'_, Vec<Shot>> {
        self.shots.lock().expect("no holder of the shots panics")
    }
}

/// The simulated devices of one running program. Only a [`Travel`] waits for
/// its move to end.
pub(crate) struct Session {
    device: Device,
    models: RwLock<Arc<Models>>,
    /// Set from the claim of the rail until the claim is dropped.
    moving: AtomicBool,
}

/// The claim on the rail for one move.
pub(crate) struct Travel<'a> {
    session: &'a Session,
    models: Arc<Models>,
}

/// How a move ended, and the position the rail has then counted to.
pub(crate) struct Moved {
    pub outcome: Result<(), RailError>,
    pub position_nm: Option<i64>,
}

/// Where the rail is.
pub(crate) struct Position {
    /// `None` while unknown, until the rail is homed.
    pub counted_nm: Option<i64>,
    pub carriage_nm: i64,
}

/// The camera at one instant.
pub(crate) struct CameraReading {
    pub status: CameraStatus,
    /// The charge left, in percent of the profile's battery.
    pub battery_percent: f64,
    /// The shots taken since the start.
    pub shots: usize,
    pub now: Duration,
}

/// A shot just taken.
pub(crate) struct Fired {
    pub number: usize,
    pub shot: Shot,
    pub now: Duration,
}

impl Session {
    /// The devices in their start state.
    pub fn new(device: Device) -> Result<Self, ParamError> {
        let models = Models::new(&device)?;
        Ok(Self {
            device,
            models: RwLock::new(Arc::new(models)),
            moving: AtomicBool::new(false),
        })
    }

    pub fn device(&self) -> &Device {
        &self.device
    }

    fn models(&self) -> Arc<Models> {
        Arc::clone(&self.models.read().expect("no holder of the models panics"))
    }

    /// The time on the devices' clock, which starts anew with a reset.
    pub fn now(&self) -> Duration {
        self.models().clock.now()
    }

    /// Claims the rail for one move; [`Busy`](RailError::Busy) while it is
    /// claimed.
    pub fn claim_rail(&self) -> Result<Travel<'_>, RailError> {
        if self.moving.swap(true, Ordering::SeqCst) {
            return Err(RailError::Busy);
        }
        Ok(Travel {
            session: self,
            models: self.models(),
        })
    }

    /// Ends the running move, waiting for a claimed one to start first.
    pub fn stop(&self) -> Result<(), RailError> {
        loop {
            let models = self.models();
            // Read before the stop: a stop that finds no motion does nothing.
            let started = models.rail.motion().phase != Phase::Idle;
            models.rail.stop()?;
            if started || !self.moving.load(Ordering::SeqCst) {
                return Ok(());
            }
            thread::yield_now();
        }
    }

    pub fn position(&self) -> Position {
        let models = self.models();
        Position {
            counted_nm: models.rail.counted_position_nm(),
            carriage_nm: models.rail.carriage_nm(),
        }
    }

    pub fn camera(&self) -> CameraReading {
        let models = self.models();
        let status = models.camera.status();
        let full = self.device.full_charge;
        CameraReading {
            status,
            battery_percent: if full > 0.0 {
                100.0 * status.battery / full
            } else {
                0.0
            },
            shots: models.shots().len(),
            now: models.clock.now(),
        }
    }

    /// Takes a shot if the camera is ready, and records what its photo needs.
    pub fn fire(&self) -> Result<Fired, FireError> {
        let models = self.models();
        // Held over the fire, so that shots are numbered in the order taken.
        let mut shots = models.shots();
        let capture = models.camera.fire()?;
        let now = models.clock.now();
        let rail = &self.device.rail;
        // The swing left when the exposure starts, by the rail's decay.
        let wait = capture.exposure_start.saturating_sub(now).as_secs_f64();
        let decay = (-wait / rail.rail.settle_time_constant_s).exp();
        let shot = Shot {
            offset_nm: models.rail.carriage_nm() - self.device.subject_at_nm,
            f_number: self.device.f_number,
            shake_nm: Shot::shake_nm(
                models.rail.residual_amplitude_nm() * decay,
                models.rail.motion().velocity_nm_per_s,
                capture.exposure_end - capture.exposure_start,
            ),
            shake_direction_rad: rail.shake_direction_rad,
        };
        shots.push(shot);
        Ok(Fired {
            number: shots.len(),
            shot,
            now,
        })
    }

    /// The photo of shot `number`, from 1, as a 16-bit linear RGB PNG.
    pub fn photo(&self, number: u64) -> Result<Vec<u8>, Refusal> {
        let index = usize::try_from(number).ok().and_then(|n| n.checked_sub(1));
        let shot = index
            .and_then(|i| self.models().shots().get(i).copied())
            .ok_or(Refusal::UnknownShot(number))?;
        let no_photo = |e: &dyn fmt::Display| Refusal::NoPhoto(e.to_string());
        let photo = self
            .device
            .scene
            .photo(&self.device.camera.lens, &shot)
            .map_err(|e| no_photo(&e))?;
        png_bytes(&photo).map_err(|e| no_photo(&e))
    }

    /// Puts the devices back into their start state, with no shots.
    pub fn reset(&self) -> Result<(), RailError> {
        let mut models = self.models.write().expect("no holder of the models panics");
        if self.moving.load(Ordering::SeqCst) {
            return Err(RailError::Busy);
        }
        let fresh = Models::new(&self.device).expect("the start state was built once before");
        *models = Arc::new(fresh);
        Ok(())
    }
}

impl Travel<'_> {
    /// Homes the rail and returns when it is there.
    pub fn home(self) -> Moved {
        let outcome = self.models.rail.home();
        self.moved(outcome)
    }

    /// Moves the rail and returns when it is there.
    pub fn move_to(self, target_nm: i64) -> Moved {
        let outcome = self.models.rail.move_to(target_nm);
        self.moved(outcome)
    }

    fn moved(&self, outcome: Result<(), RailError>) -> Moved {
        Moved {
            outcome,
            position_nm: self.models.rail.counted_position_nm(),
        }
    }
}

impl Drop for Travel<'_> {
    fn drop(&mut self) {
        self.session.moving.store(false, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::{Duration, Instant};

    use clap::Parser;
    use focusrailphantom::camera::{FireError, Refusal as CameraRefusal};
    use focusrailphantom::profile::{CameraProfile, RailProfile};
    use focusrailphantom::rail::{RailError, RailParams};

    use super::Session;

    #[derive(Parser)]
    struct Flags {
        #[command(flatten)]
        device: crate::DeviceArgs,
    }

    fn session(flags: &str) -> Session {
        let args = std::iter::once("serve").chain(flags.split_whitespace());
        let flags = Flags::try_parse_from(args).expect("known flags");
        let device = crate::prepare_device(flags.device).expect("good flags");
        Session::new(device).expect("valid profiles")
    }

    /// How long a move from rest to rest takes.
    fn duration(rail: &RailParams, distance_nm: f64) -> Duration {
        let (v, a) = (rail.top_speed_nm_per_s, rail.acceleration_nm_per_s2);
        let seconds = if distance_nm >= v * v / a {
            2.0 * v / a + (distance_nm - v * v / a) / v
        } else {
            2.0 * (distance_nm / a).sqrt()
        };
        Duration::from_secs_f64(seconds)
    }

    #[test]
    fn every_shipped_profile_runs_on_the_real_clock() {
        for rail in RailProfile::names() {
            let params = RailProfile::shipped(rail).expect("shipped").rail;
            for camera in CameraProfile::names() {
                let session = session(&format!("--rail {rail} --camera {camera}"));
                let start = Instant::now();
                let moved = session.claim_rail().expect("idle").move_to(1_000_000);
                let took = start.elapsed();
                assert_eq!(moved.outcome, Ok(()), "{rail}, {camera}");
                assert_eq!(moved.position_nm, Some(1_000_000), "{rail}, {camera}");
                let least = duration(&params, 1e6);
                assert!(took >= least, "{rail}, {camera}: {took:?} < {least:?}");
            }
        }
    }

    #[test]
    fn same_flags_same_session() {
        let run = || {
            let session = session("--not-homed --card-free 2");
            let seen = || {
                let camera = session.camera();
                (
                    session.position().counted_nm,
                    camera.status.card_free,
                    camera.shots,
                )
            };
            let mut states = vec![seen()];
            assert_eq!(session.claim_rail().expect("idle").home().outcome, Ok(()));
            states.push(seen());
            let moved = session.claim_rail().expect("idle").move_to(1_000_000);
            assert_eq!(moved.outcome, Ok(()));
            states.push(seen());
            let fires = [(); 3].map(|()| {
                let fired = loop {
                    match session.fire() {
                        Err(FireError::NotReady { until, .. }) => {
                            thread::sleep(until.saturating_sub(session.now()));
                        }
                        fired => break fired,
                    }
                };
                states.push(seen());
                fired.map(|fired| fired.number)
            });
            (states, fires)
        };
        let first = run();
        let at = Some(1_000_000);
        assert_eq!(
            first.0,
            [
                (None, 2, 0),
                (Some(0), 2, 0),
                (at, 2, 0),
                (at, 1, 1),
                (at, 0, 2),
                (at, 0, 2),
            ]
        );
        assert_eq!(
            first.1,
            [
                Ok(1),
                Ok(2),
                Err(FireError::Refused(CameraRefusal::CardFull))
            ]
        );
        assert_eq!(run(), first);
    }

    #[test]
    fn stop_and_reads_overtake_a_running_move() {
        const TARGET: i64 = 20_000_000;
        let session = session("--rail long-travel");
        thread::scope(|scope| {
            let travel = session.claim_rail().expect("idle");
            let moving = scope.spawn(|| travel.move_to(TARGET));
            // Past the ramp of 2.8 mm, so the rail cruises.
            while session.position().counted_nm < Some(4_000_000) {
                thread::sleep(Duration::from_millis(1));
            }
            let reads = scope.spawn(|| (session.position(), session.camera()));
            let (position, camera) = reads.join().expect("the reads");
            assert!(!moving.is_finished(), "the reads waited for the move");
            assert!(position.counted_nm < Some(TARGET));
            assert_eq!(camera.status.card_free, 3_000);

            let stop = scope.spawn(|| session.stop());
            assert_eq!(stop.join().expect("the stop"), Ok(()));
            let moved = moving.join().expect("the move");
            assert_eq!(moved.outcome, Err(RailError::Stopped));
            let at = moved.position_nm.expect("a homed rail");
            assert!(0 < at && at < TARGET, "stopped at {at}");
        });
    }

    #[test]
    fn a_stop_ends_a_move_that_has_not_started_yet() {
        let session = session("--rail long-travel");
        thread::scope(|scope| {
            let travel = session.claim_rail().expect("idle");
            assert_eq!(session.claim_rail().err(), Some(RailError::Busy));
            let stop = scope.spawn(|| session.stop());
            thread::sleep(Duration::from_millis(20));
            let moved = travel.move_to(20_000_000);
            assert_eq!(moved.outcome, Err(RailError::Stopped));
            assert_eq!(stop.join().expect("the stop"), Ok(()));
        });
    }
}
