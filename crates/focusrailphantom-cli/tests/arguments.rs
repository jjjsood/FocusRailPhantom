// SPDX-License-Identifier: GPL-3.0-only

mod common;

use std::fs;
use std::path::Path;
use std::process::Output;

use common::{files, run, scene_dir, stderr, text, tmp_dir};
use focusrailphantom::image::Scene;
use focusrailphantom::profile::{CameraProfile, RailProfile};

/// Runs a short stack of `scene` into `out`, with `flags` replacing what they
/// name.
fn run_with(scene: &Path, out: &Path, flags: &str) -> Output {
    let mut args: Vec<&str> = flags.split_whitespace().collect();
    for [flag, value] in [
        ["--scene", text(scene)],
        ["--start", "-0.5"],
        ["--end", "0.5"],
        ["--step", "0.25"],
    ] {
        if !args.contains(&flag) {
            args.extend([flag, value]);
        }
    }
    args.extend(["--out", text(out)]);
    run(&args)
}

/// Asserts a refusal before the first move: exit code 2 and a message that
/// starts at `flag` and holds `fragment`.
fn assert_bad(output: &Output, flag: &str, fragment: &str) {
    let message = stderr(output);
    assert_eq!(output.status.code(), Some(2), "{flag}: {message}");
    assert!(
        message.starts_with(&format!("error: {flag}: ")),
        "{flag}: {message}"
    );
    assert!(message.contains(fragment), "{fragment}: {message}");
}

#[test]
fn bad_input_is_refused_before_the_first_move() {
    let dir = tmp_dir("bad_input");
    let scene = scene_dir(&dir);
    let out = dir.join("out");
    let cases = [
        ("--scene stag_beetle", "--scene", "no shipped scene"),
        ("--scene /nowhere/scene", "--scene", "scene.json"),
        ("--rail monorail", "--rail", "no shipped profile"),
        ("--camera pinhole", "--camera", "no shipped profile"),
        ("--rail missing.toml", "--rail", "missing.toml"),
        (
            "--camera /nowhere/camera",
            "--camera",
            "/nowhere/camera: No such file",
        ),
        ("--start nan", "--start", "not NaN"),
        ("--subject-at inf", "--subject-at", "not inf"),
        ("--start -1.5", "--start", "scene's travel"),
        ("--start 1.5", "--start", "scene's travel"),
        ("--end 1.5", "--end", "scene's travel"),
        // Inside the travel, but the carriage trails the motor.
        ("--start -0.999", "--start", "backlash"),
        ("--end -0.75", "--end", "below --start"),
        ("--step 0", "--step", "microstep"),
        ("--step -0.25", "--step", "microstep"),
        ("--step 0.002", "--step", "microstep of 0.0025 mm"),
        ("--f-number 1.4", "--f-number", "f/2.8 to f/22"),
        ("--f-number 32", "--f-number", "f/2.8 to f/22"),
        ("--settle -1", "--settle", "seconds"),
        ("--battery-percent 101", "--battery-percent", "0 to 100"),
    ];
    for (flags, flag, fragment) in cases {
        assert_bad(&run_with(&scene, &out, flags), flag, fragment);
        assert!(!out.exists(), "{flags} wrote to the folder");
    }
}

#[test]
fn a_shot_the_rail_would_round_past_the_travel_is_refused() {
    let dir = tmp_dir("rounding");
    let scene = scene_dir(&dir);
    let rail = dir.join("coarse.toml");
    fs::write(
        &rail,
        "description = \"A coarse rail without slack.\"
         shake_direction_rad = 0.0
         [rail]
         step_nm = 1_000_000
         top_speed_nm_per_s = 5_000_000.0
         acceleration_nm_per_s2 = 20_000_000.0
         backlash_nm = 0
         low_stop_nm = 0
         high_stop_nm = 100_000_000
         settle_amplitude_nm = 0.0
         settle_time_constant_s = 0.2",
    )
    .expect("write the rail");
    let out = dir.join("out");
    // The last shot at 0.6 mm sends the rail to 50.5 mm, which rounds to the
    // microstep 1.1 mm past the reference.
    let flags = format!(
        "--rail {} --subject-at 49.9 --start -0.4 --end 0.6 --step 1",
        text(&rail)
    );
    assert_bad(&run_with(&scene, &out, &flags), "--end", "scene's travel");
    assert!(!out.exists());
}

#[test]
fn an_output_folder_in_use_is_refused() {
    let dir = tmp_dir("used_out");
    let scene = scene_dir(&dir);
    let out = dir.join("out");
    fs::create_dir(&out).expect("create the folder");
    fs::write(out.join("kept.txt"), "kept").expect("write a file");
    assert_bad(&run_with(&scene, &out, ""), "--out", "not empty");
    assert_eq!(files(&out), ["kept.txt"]);

    let file = out.join("kept.txt");
    assert_bad(&run_with(&scene, &file, ""), "--out", "kept.txt");

    fs::remove_file(&file).expect("empty the folder");
    let output = run_with(&scene, &out, "");
    assert!(output.status.success(), "{}", stderr(&output));
}

#[test]
fn help_and_readme_name_what_ships_and_the_exit_codes() {
    let output = run(&["--help"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let help = String::from_utf8(output.stdout).expect("UTF-8 help");
    for fragment in [
        "--scene <NAME|DIR>",
        "[default: cicindela_campestris_front]",
        "--rail <NAME|FILE>",
        "[default: standard-stepper]",
        "--camera <NAME|FILE>",
        "[default: mirrorless-electronic-shutter]",
        "--start <MM>",
        "--end <MM>",
        "--step <MM>",
        "--subject-at <MM>",
        "[default: the middle of the rail's travel]",
        "--f-number <N>",
        "[default: 8]",
        "--settle <S>",
        "in seconds",
        "[default: 1]",
        "--battery-percent <PERCENT>",
        "[default: 100]",
        "--card-free <SHOTS>",
        "[default: the camera profile's card]",
        "--not-homed",
        "--refuse-move",
        "--misfire",
        "--no-answer",
        "--stuck-axis",
        "--power-cut-before <SHOT>",
        "[default: no cut]",
        "--out <DIR>",
    ] {
        assert!(help.contains(fragment), "--help lacks {fragment}: {help}");
    }

    let readme = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../README.md"))
        .expect("the README");
    let names = [Scene::names(), RailProfile::names(), CameraProfile::names()];
    for name in names.concat() {
        assert!(help.contains(name), "--help lacks {name}");
        assert!(readme.contains(name), "the README lacks {name}");
    }
    for (code, meaning) in [
        (0, "the stack is complete"),
        (
            1,
            "any other failure, such as a file that cannot be written",
        ),
        (2, "bad input, refused before the first move"),
        (3, "the rail ran into an end stop"),
        (4, "the card is full"),
        (5, "the battery is empty"),
        (6, "the rail's position is lost"),
        (7, "the rail refused a move"),
        (8, "the trigger failed"),
        (9, "the rail or the camera does not answer"),
        (10, "the rail did not reach the commanded position"),
    ] {
        let line = format!("  {code}  {meaning}");
        assert!(help.contains(&line), "--help lacks {line}: {help}");
        let row = format!("| {code} | {meaning} |");
        assert!(readme.contains(&row), "the README lacks {row}");
    }
    for flag in ["--refuse-move", "--misfire", "--no-answer", "--stuck-axis"] {
        assert!(readme.contains(flag), "the README lacks {flag}");
    }
}
