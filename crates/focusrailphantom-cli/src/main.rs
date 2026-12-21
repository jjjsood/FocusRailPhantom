// SPDX-License-Identifier: GPL-3.0-only
//! Runs a focus stack against the simulated rail and camera.

mod run;

use std::fmt::Write;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf, is_separator};
use std::process::ExitCode;
use std::time::Duration;

use clap::{CommandFactory, FromArgMatches, Parser, error};
use focusrailphantom::image::{PhotoError, Scene};
use focusrailphantom::profile::{CameraProfile, RailProfile};

use run::{EXIT_CODES, Stack, Stop};

/// Runs a focus stack on a simulated rail and camera, and writes one photo per
/// shot and a timing file.
#[derive(Debug, Parser)]
#[command(allow_negative_numbers = true)]
struct Args {
    /// Scene: a shipped name or a folder
    #[arg(long, value_name = "NAME|DIR", default_value = Scene::names()[0])]
    scene: String,
    /// Rail profile: a shipped name or a file
    #[arg(long, value_name = "NAME|FILE", default_value = "standard-stepper")]
    rail: String,
    /// Camera profile: a shipped name or a file
    #[arg(
        long,
        value_name = "NAME|FILE",
        default_value = "mirrorless-electronic-shutter"
    )]
    camera: String,
    /// First shot, in mm from the scene's reference position, positive towards
    /// the subject
    #[arg(long, value_name = "MM")]
    start: f64,
    /// Last position a shot may be taken at, in mm, counted like --start
    #[arg(long, value_name = "MM")]
    end: f64,
    /// Distance between shots, in mm
    #[arg(long, value_name = "MM")]
    step: f64,
    /// Rail position of the scene's reference position, in mm from the low end
    /// stop [default: the middle of the rail's travel]
    #[arg(long, value_name = "MM")]
    subject_at: Option<f64>,
    /// Aperture, as the f-number marked on the lens
    #[arg(long, value_name = "N", default_value_t = 8.0)]
    f_number: f64,
    /// Wait between the end of a move and the shot, in seconds
    #[arg(long, value_name = "S", default_value_t = 1.0)]
    settle: f64,
    /// Charge in the battery at the start, in percent
    #[arg(long, value_name = "PERCENT", default_value_t = 100.0)]
    battery_percent: f64,
    /// Free space on the card, in shots [default: the camera profile's card]
    #[arg(long, value_name = "SHOTS")]
    card_free: Option<u64>,
    /// Start with a rail that does not know its position
    #[arg(long)]
    not_homed: bool,
    /// Make the rail refuse its first move
    #[arg(long)]
    refuse_move: bool,
    /// Make the camera's first trigger fail
    #[arg(long)]
    misfire: bool,
    /// Start with a rail and a camera that do not answer
    #[arg(long)]
    no_answer: bool,
    /// Start with a rail whose moves report success without moving
    #[arg(long)]
    stuck_axis: bool,
    /// Cut the rail's power before the move to this shot, counted from 1
    /// [default: no cut]
    #[arg(long, value_name = "SHOT", value_parser = clap::value_parser!(i64).range(1..))]
    power_cut_before: Option<i64>,
    /// Folder for the photos and the timing file; new or empty
    #[arg(long, value_name = "DIR")]
    out: PathBuf,
}

/// What can be picked and how the program ends, shown below the flags.
fn after_help() -> String {
    let mut text = format!(
        "Shipped scenes: {}\nRail profiles: {}\nCamera profiles: {}\n\nExit codes:",
        Scene::names().join(", "),
        RailProfile::names().join(", "),
        CameraProfile::names().join(", "),
    );
    for (code, meaning) in EXIT_CODES {
        write!(text, "\n  {code}  {meaning}").expect("writing to a string succeeds");
    }
    text
}

/// Whether a flag's value names a file or folder rather than something shipped.
fn is_path(value: &str) -> bool {
    value.chars().any(is_separator) || value.ends_with(".toml")
}

/// Millimetres as whole nanometres.
fn nm(flag: &str, mm: f64) -> Result<i64, String> {
    if mm.is_finite() {
        Ok((mm * 1e6).round() as i64)
    } else {
        Err(format!("{flag}: needs a number of millimetres, not {mm}"))
    }
}

fn mm(nm: i64) -> f64 {
    nm as f64 / 1e6
}

/// Checks everything that can be known before the first move. An error starts
/// with the flag it is about.
fn prepare(args: Args) -> Result<Stack, String> {
    let scene = if is_path(&args.scene) {
        Scene::load(Path::new(&args.scene)).map_err(|e| format!("{}: {e}", args.scene))
    } else {
        Scene::shipped(&args.scene).map_err(|e| e.to_string())
    }
    .map_err(|e| format!("--scene: {e}"))?;
    let rail = if is_path(&args.rail) {
        RailProfile::from_file(&args.rail)
    } else {
        RailProfile::shipped(&args.rail)
    }
    .map_err(|e| format!("--rail: {e}"))?;
    let mut camera = if is_path(&args.camera) {
        CameraProfile::from_file(&args.camera)
    } else {
        CameraProfile::shipped(&args.camera)
    }
    .map_err(|e| format!("--camera: {e}"))?;

    let start = nm("--start", args.start)?;
    let end = nm("--end", args.end)?;
    let step = nm("--step", args.step)?;
    let subject_at = match args.subject_at {
        Some(position) => nm("--subject-at", position)?,
        None => i64::midpoint(rail.rail.low_stop_nm, rail.rail.high_stop_nm),
    };

    let (min, max) = scene.travel_nm();
    let travel = format!("the scene's travel of {} to {} mm", mm(min), mm(max));
    for (flag, position) in [("--start", start), ("--end", end)] {
        if !(min..=max).contains(&position) {
            return Err(format!("{flag}: {} mm is outside {travel}", mm(position)));
        }
    }
    if end < start {
        return Err(format!("--end: {} mm is below --start", mm(end)));
    }
    let microstep = rail.rail.step_nm;
    if step < microstep {
        return Err(format!(
            "--step: {} mm is below the rail's microstep of {} mm",
            mm(step),
            mm(microstep)
        ));
    }
    let shots = (end - start) / step + 1;

    // The rail drives to the whole microstep nearest to a position, ties away
    // from zero, and the carriage trails it by up to the backlash.
    let reached = |offset: i64| {
        let (at, micro) = (i128::from(subject_at), i128::from(microstep));
        let target = at + i128::from(offset);
        (target.abs() + micro / 2) / micro * micro * target.signum() - at
    };
    if reached(start) - i128::from(rail.rail.backlash_nm) < i128::from(min) {
        return Err(format!(
            "--start: with the rail's backlash and microsteps the first shot can fall below {travel}"
        ));
    }
    if reached(start + (shots - 1) * step) > i128::from(max) {
        return Err(format!(
            "--end: with the rail's microsteps the last shot can fall above {travel}"
        ));
    }

    let lens = camera.lens;
    if !(lens.min_f_number..=lens.max_f_number).contains(&args.f_number) {
        let refusal = PhotoError::FNumber {
            f_number: args.f_number,
            min_f_number: lens.min_f_number,
            max_f_number: lens.max_f_number,
        };
        return Err(format!("--f-number: {refusal}"));
    }
    let settle = Duration::try_from_secs_f64(args.settle).map_err(|_| {
        format!(
            "--settle: needs a number of seconds that is not negative, not {}",
            args.settle
        )
    })?;
    if !(0.0..=100.0).contains(&args.battery_percent) {
        return Err(format!(
            "--battery-percent: needs 0 to 100, not {}",
            args.battery_percent
        ));
    }
    camera.camera.battery_capacity *= args.battery_percent / 100.0;
    if let Some(free) = args.card_free {
        camera.camera.card_shots = free;
    }
    let out = &args.out;
    let in_use = match fs::read_dir(out) {
        Ok(mut entries) => entries.next().is_some(),
        Err(e) if e.kind() == ErrorKind::NotFound => false,
        Err(e) => return Err(format!("--out: {}: {e}", out.display())),
    };
    if in_use {
        return Err(format!("--out: {} is not empty", out.display()));
    }

    Ok(Stack {
        scene,
        rail,
        camera,
        start_nm: start,
        step_nm: step,
        shots,
        subject_at_nm: subject_at,
        f_number: args.f_number,
        settle,
        not_homed: args.not_homed,
        refuse_move: args.refuse_move,
        misfire: args.misfire,
        no_answer: args.no_answer,
        stuck_axis: args.stuck_axis,
        power_cut_before: args.power_cut_before,
        out: args.out,
    })
}

fn main() -> ExitCode {
    let mut command = Args::command().after_help(after_help());
    let matches = command.get_matches_mut();
    let args = Args::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    let stack = prepare(args).unwrap_or_else(|message| {
        command
            .error(error::ErrorKind::ValueValidation, message)
            .exit()
    });
    match run::run(stack) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Stop { code, message }) => {
            eprintln!("{message}");
            ExitCode::from(code)
        }
    }
}
