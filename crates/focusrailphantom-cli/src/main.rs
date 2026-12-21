// SPDX-License-Identifier: GPL-3.0-only
//! Runs a focus stack against the simulated rail and camera, or serves them on
//! a local port.

mod interface;
mod run;
mod scene;
mod session;

use std::fmt::Write;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf, is_separator};
use std::process::ExitCode;
use std::time::Duration;

use clap::{CommandFactory, FromArgMatches, Parser, Subcommand, error};
use focusrailphantom::image::{PhotoError, Scene};
use focusrailphantom::profile::{CameraProfile, RailProfile};

use run::{Device, EXIT_CODES, Stack, Stop};

/// Runs a focus stack on a simulated rail and camera, and writes one photo per
/// shot and a timing file.
#[derive(Debug, Parser)]
#[command(
    allow_negative_numbers = true,
    args_conflicts_with_subcommands = true,
    subcommand_negates_reqs = true
)]
struct Args {
    #[command(flatten)]
    device: DeviceArgs,
    #[command(flatten)]
    stack: Option<StackArgs>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Serves a rail and a camera on a local port until stopped
    #[command(allow_negative_numbers = true)]
    Serve {
        #[command(flatten)]
        device: DeviceArgs,
        /// Port on 127.0.0.1; 0 picks a free one
        #[arg(long, value_name = "PORT", default_value_t = 7878)]
        port: u16,
    },
}

/// The simulated devices and the state they start in.
#[derive(Debug, clap::Args)]
struct DeviceArgs {
    /// Scene: a folder or a shipped name; a shipped scene that is missing is
    /// downloaded beside the program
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
    /// Rail position of the scene's reference position, in mm from the low end
    /// stop [default: the middle of the rail's travel]
    #[arg(long, value_name = "MM")]
    subject_at: Option<f64>,
    /// Aperture, as the f-number marked on the lens
    #[arg(long, value_name = "N", default_value_t = 8.0)]
    f_number: f64,
    /// Charge in the battery at the start, in percent
    #[arg(long, value_name = "PERCENT", default_value_t = 100.0)]
    battery_percent: f64,
    /// Free space on the card, in shots [default: the camera profile's card]
    #[arg(long, value_name = "SHOTS")]
    card_free: Option<u64>,
    /// Start with a rail that does not know its position
    #[arg(long)]
    not_homed: bool,
}

/// What only a stack run takes.
#[derive(Debug, clap::Args)]
struct StackArgs {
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
    /// Wait between the end of a move and the shot, in seconds
    #[arg(long, value_name = "S", default_value_t = 1.0)]
    settle: f64,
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

/// What can be picked by name.
fn shipped() -> String {
    format!(
        "Shipped scenes: {}\nRail profiles: {}\nCamera profiles: {}",
        Scene::names().join(", "),
        RailProfile::names().join(", "),
        CameraProfile::names().join(", "),
    )
}

/// What can be picked and how a stack run ends, shown below its flags.
fn after_help() -> String {
    let mut text = format!("{}\n\nExit codes:", shipped());
    for (code, meaning) in EXIT_CODES {
        write!(text, "\n  {code}  {meaning}").expect("writing to a string succeeds");
    }
    text
}

/// The same for `serve`, shown below its flags.
fn serve_help() -> String {
    format!(
        "{}\nTyped words: {}\n\nExit codes:\n  1  cannot listen on the port\n  2  bad input, refused before listening",
        shipped(),
        interface::event_words()
    )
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

/// Checks the device flags and loads what they name. An error starts with the
/// flag it is about.
fn prepare_device(args: DeviceArgs) -> Result<Device, String> {
    let scene = if is_path(&args.scene) {
        Scene::load(Path::new(&args.scene)).map_err(|e| format!("{}: {e}", args.scene))
    } else {
        scene::shipped(&args.scene)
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

    let subject_at = match args.subject_at {
        Some(position) => nm("--subject-at", position)?,
        None => i64::midpoint(rail.rail.low_stop_nm, rail.rail.high_stop_nm),
    };
    let lens = camera.lens;
    if !(lens.min_f_number..=lens.max_f_number).contains(&args.f_number) {
        let refusal = PhotoError::FNumber {
            f_number: args.f_number,
            min_f_number: lens.min_f_number,
            max_f_number: lens.max_f_number,
        };
        return Err(format!("--f-number: {refusal}"));
    }
    if !(0.0..=100.0).contains(&args.battery_percent) {
        return Err(format!(
            "--battery-percent: needs 0 to 100, not {}",
            args.battery_percent
        ));
    }
    let full_charge = camera.camera.battery_capacity;
    camera.camera.battery_capacity *= args.battery_percent / 100.0;
    if let Some(free) = args.card_free {
        camera.camera.card_shots = free;
    }

    Ok(Device {
        scene,
        rail,
        camera,
        full_charge,
        subject_at_nm: subject_at,
        f_number: args.f_number,
        not_homed: args.not_homed,
    })
}

/// Checks everything that can be known before the first move. An error starts
/// with the flag it is about.
fn prepare(device: DeviceArgs, args: StackArgs) -> Result<Stack, String> {
    let device = prepare_device(device)?;
    let start = nm("--start", args.start)?;
    let end = nm("--end", args.end)?;
    let step = nm("--step", args.step)?;
    let subject_at = device.subject_at_nm;
    let rail = &device.rail.rail;

    let (min, max) = device.scene.travel_nm();
    let travel = format!("the scene's travel of {} to {} mm", mm(min), mm(max));
    for (flag, position) in [("--start", start), ("--end", end)] {
        if !(min..=max).contains(&position) {
            return Err(format!("{flag}: {} mm is outside {travel}", mm(position)));
        }
    }
    if end < start {
        return Err(format!("--end: {} mm is below --start", mm(end)));
    }
    let microstep = rail.step_nm;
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
    if reached(start) - i128::from(rail.backlash_nm) < i128::from(min) {
        return Err(format!(
            "--start: with the rail's backlash and microsteps the first shot can fall below {travel}"
        ));
    }
    if reached(start + (shots - 1) * step) > i128::from(max) {
        return Err(format!(
            "--end: with the rail's microsteps the last shot can fall above {travel}"
        ));
    }

    let settle = Duration::try_from_secs_f64(args.settle).map_err(|_| {
        format!(
            "--settle: needs a number of seconds that is not negative, not {}",
            args.settle
        )
    })?;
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
        device,
        start_nm: start,
        step_nm: step,
        shots,
        settle,
        refuse_move: args.refuse_move,
        misfire: args.misfire,
        no_answer: args.no_answer,
        stuck_axis: args.stuck_axis,
        power_cut_before: args.power_cut_before,
        out: args.out,
    })
}

fn main() -> ExitCode {
    let mut command = Args::command()
        .after_help(after_help())
        .mut_subcommand("serve", |serve| serve.after_help(serve_help()));
    let matches = command.get_matches_mut();
    let args = Args::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    let bad_input = |command: &mut clap::Command, message| -> ! {
        command
            .error(error::ErrorKind::ValueValidation, message)
            .exit()
    };
    if let Some(Command::Serve { device, port }) = args.command {
        let serve = command
            .find_subcommand_mut("serve")
            .expect("`serve` is a subcommand");
        let names = format!(
            "scene {}, rail {}, camera {}",
            device.scene, device.rail, device.camera
        );
        let device = prepare_device(device).unwrap_or_else(|message| bad_input(serve, message));
        return match interface::serve(device, &names, port) {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                eprintln!("{message}");
                ExitCode::FAILURE
            }
        };
    }
    let stack_args = args
        .stack
        .expect("the parser requires the stack flags of a stack run");
    let stack =
        prepare(args.device, stack_args).unwrap_or_else(|message| bad_input(&mut command, message));
    match run::run(stack) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Stop { code, message }) => {
            eprintln!("{message}");
            ExitCode::from(code)
        }
    }
}
