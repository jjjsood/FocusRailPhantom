// SPDX-License-Identifier: GPL-3.0-only
//! One stack: move, wait, fire and photograph at every position.

use std::error::Error;
use std::fmt;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use focusrailphantom::camera::{Camera, CameraFault, Capture, FireError, Refusal};
use focusrailphantom::clock::{Clock, VirtualClock};
use focusrailphantom::image::{Photo, Scene, Shot};
use focusrailphantom::profile::{CameraProfile, RailProfile};
use focusrailphantom::rail::{Rail, RailError, RailFault};

/// A stack whose input has been checked. Positions are in nanometres.
pub(crate) struct Stack {
    pub scene: Scene,
    pub rail: RailProfile,
    pub camera: CameraProfile,
    /// The first shot's offset from the scene's reference position.
    pub start_nm: i64,
    pub step_nm: i64,
    pub shots: i64,
    /// Where the scene's reference position lies on the rail.
    pub subject_at_nm: i64,
    pub f_number: f64,
    pub settle: Duration,
    pub not_homed: bool,
    pub refuse_move: bool,
    pub misfire: bool,
    pub no_answer: bool,
    pub stuck_axis: bool,
    /// The shot before whose move the power is cut.
    pub power_cut_before: Option<i64>,
    pub out: PathBuf,
}

/// Why a run ended before its last shot.
pub(crate) struct Stop {
    pub code: u8,
    pub message: String,
}

const FAILED: u8 = 1;
const END_STOP: u8 = 3;
const CARD_FULL: u8 = 4;
const BATTERY_EMPTY: u8 = 5;
const NOT_HOMED: u8 = 6;
const MOVE_REFUSED: u8 = 7;
const TRIGGER_FAILED: u8 = 8;
const NO_ANSWER: u8 = 9;
const NOT_REACHED: u8 = 10;

/// Every exit code and what it means; 2 is the argument parser's own.
pub(crate) const EXIT_CODES: [(u8, &str); 11] = [
    (0, "the stack is complete"),
    (
        FAILED,
        "any other failure, such as a file that cannot be written",
    ),
    (2, "bad input, refused before the first move"),
    (END_STOP, "the rail ran into an end stop"),
    (CARD_FULL, "the card is full"),
    (BATTERY_EMPTY, "the battery is empty"),
    (NOT_HOMED, "the rail's position is lost"),
    (MOVE_REFUSED, "the rail refused a move"),
    (TRIGGER_FAILED, "the trigger failed"),
    (NO_ANSWER, "the rail or the camera does not answer"),
    (NOT_REACHED, "the rail did not reach the commanded position"),
];

/// A move that reported success and left the rail elsewhere.
#[derive(Debug)]
struct NotReached {
    commanded_nm: i64,
    counted_nm: i64,
}

impl fmt::Display for NotReached {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the axis is stuck: the rail stands at {} mm after a move to {} mm",
            crate::mm(self.counted_nm),
            crate::mm(self.commanded_nm)
        )
    }
}

impl Error for NotReached {}

/// The exit code of each reason that ends a run.
fn exit_code(error: &(dyn Error + 'static)) -> u8 {
    if error.is::<NotReached>() {
        return NOT_REACHED;
    }
    match (error.downcast_ref(), error.downcast_ref()) {
        (Some(RailError::EndStop(_)), _) => END_STOP,
        (Some(RailError::NotHomed), _) => NOT_HOMED,
        (Some(RailError::MoveRefused), _) => MOVE_REFUSED,
        (Some(RailError::NoAnswer), _) | (_, Some(FireError::NoAnswer)) => NO_ANSWER,
        (_, Some(FireError::Misfire)) => TRIGGER_FAILED,
        (_, Some(FireError::Refused(Refusal::CardFull))) => CARD_FULL,
        (_, Some(FireError::Refused(Refusal::BatteryEmpty))) => BATTERY_EMPTY,
        _ => FAILED,
    }
}

/// Names the file in the error of a write.
fn at<E: fmt::Display>(path: &Path) -> impl Fn(E) -> String {
    move |error| format!("{}: {error}", path.display())
}

/// Seconds with nine decimals.
fn seconds(time: Duration) -> String {
    format!("{}.{:09}", time.as_secs(), time.subsec_nanos())
}

/// Fires as soon as the camera is ready.
fn fire(camera: &Camera<VirtualClock>, clock: &VirtualClock) -> Result<Capture, FireError> {
    loop {
        match camera.fire() {
            Err(FireError::NotReady { until, .. }) => {
                clock.advance(until.saturating_sub(clock.now()));
            }
            taken => return taken,
        }
    }
}

/// Writes `photo` as a 16-bit linear RGB PNG.
fn write_png(path: &Path, photo: &Photo) -> Result<(), Box<dyn Error>> {
    let side = |n: usize| u32::try_from(n).expect("a scene's sides fit in 32 bits");
    let samples: Vec<u8> = photo
        .rgb
        .iter()
        .flat_map(|v| ((v.clamp(0.0, 1.0) * 65535.0).round() as u16).to_be_bytes())
        .collect();
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, side(photo.width), side(photo.height));
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Sixteen);
    encoder.set_source_gamma(png::ScaledFloat::new(1.0));
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&samples)?;
    writer.finish()?;
    fs::write(path, bytes)?;
    Ok(())
}

/// The models of one run and the file its records go to.
struct Run {
    stack: Stack,
    clock: Arc<VirtualClock>,
    rail: Rail<VirtualClock>,
    camera: Camera<VirtualClock>,
    timing: File,
}

impl Run {
    fn new(stack: Stack) -> Result<Self, Box<dyn Error>> {
        let clock = Arc::new(VirtualClock::new());
        let rail = Rail::new(stack.rail.rail, Arc::clone(&clock))?;
        let camera = Camera::new(stack.camera.camera, Arc::clone(&clock))?;
        if stack.not_homed {
            rail.power_off()?;
            rail.power_on()?;
        }
        for (set, fault) in [
            (stack.refuse_move, RailFault::RefuseMove),
            (stack.stuck_axis, RailFault::StuckAxis),
            (stack.no_answer, RailFault::NoAnswer),
        ] {
            if set {
                rail.set_fault(fault);
            }
        }
        for (set, fault) in [
            (stack.misfire, CameraFault::Misfire),
            (stack.no_answer, CameraFault::NoAnswer),
        ] {
            if set {
                camera.set_fault(fault);
            }
        }

        fs::create_dir_all(&stack.out).map_err(at(&stack.out))?;
        let path = stack.out.join("timing.csv");
        let mut timing = File::create(&path).map_err(at(&path))?;
        writeln!(
            timing,
            "shot,file,commanded_nm,reached_nm,move_start_s,move_end_s,fire_s,\
             exposure_start_s,exposure_end_s,residual_nm"
        )
        .map_err(at(&path))?;
        Ok(Self {
            stack,
            clock,
            rail,
            camera,
            timing,
        })
    }

    /// Takes shot number `shot`, from 1, and writes its photo and record.
    fn shoot(&mut self, shot: i64) -> Result<(), Box<dyn Error>> {
        let Self {
            stack,
            clock,
            rail,
            camera,
            timing,
        } = self;
        if stack.power_cut_before == Some(shot) {
            rail.power_off()?;
            rail.power_on()?;
        }
        let offset = stack.start_nm + (shot - 1) * stack.step_nm;
        // A position past what the rail can count is past its end stop too.
        let commanded = stack.subject_at_nm.saturating_add(offset);
        let move_start = clock.now();
        rail.move_to(commanded)?;
        let move_end = clock.now();
        // A move can report success and leave the rail where it was.
        let counted = rail
            .counted_position_nm()
            .expect("a rail that moved to a position knows where it is");
        if counted.abs_diff(commanded) > (stack.rail.rail.step_nm / 2).unsigned_abs() {
            return Err(Box::new(NotReached {
                commanded_nm: commanded,
                counted_nm: counted,
            }));
        }

        clock.advance(stack.settle);
        let capture = fire(camera, clock)?;
        let fired = clock.now();
        clock.advance(capture.exposure_start.saturating_sub(fired));
        let residual = rail.residual_amplitude_nm();
        let exposure = capture.exposure_end - capture.exposure_start;
        let shake_nm = Shot::shake_nm(residual, rail.motion().velocity_nm_per_s, exposure);
        let reached = rail.carriage_nm();
        clock.advance(exposure);

        let photo = stack.scene.photo(
            &stack.camera.lens,
            &Shot {
                offset_nm: reached - stack.subject_at_nm,
                f_number: stack.f_number,
                shake_nm,
                shake_direction_rad: stack.rail.shake_direction_rad,
            },
        )?;
        let file = format!("shot_{shot:04}.png");
        let path = stack.out.join(&file);
        write_png(&path, &photo).map_err(at(&path))?;
        writeln!(
            timing,
            "{shot},{file},{commanded},{reached},{},{},{},{},{},{residual:.3}",
            seconds(move_start),
            seconds(move_end),
            seconds(fired),
            seconds(capture.exposure_start),
            seconds(capture.exposure_end),
        )
        .map_err(at(&stack.out.join("timing.csv")))?;
        Ok(())
    }
}

/// Shoots the whole stack. The photos and records written before a stop stay.
pub(crate) fn run(stack: Stack) -> Result<(), Stop> {
    let shots = stack.shots;
    let mut run = Run::new(stack).map_err(|e| Stop {
        code: FAILED,
        message: e.to_string(),
    })?;
    for shot in 1..=shots {
        run.shoot(shot).map_err(|e| Stop {
            code: exit_code(&*e),
            message: format!("stopped at shot {shot} of {shots}: {e}"),
        })?;
    }
    Ok(())
}
