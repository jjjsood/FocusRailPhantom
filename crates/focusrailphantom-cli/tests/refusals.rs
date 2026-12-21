// SPDX-License-Identifier: GPL-3.0-only

mod common;

use common::{files, outputs, rows, scene_dir, stack, stderr, tmp_dir};

/// Runs a stack of five shots that is refused at `shot`, and asserts the exit
/// code, the sentence and that the earlier shots stay.
fn assert_refused(name: &str, flags: &str, code: i32, shot: usize, reason: &str) {
    let dir = tmp_dir(name);
    let out = dir.join("out");
    let flags = format!("--start -0.5 --end 0.5 --step 0.25 {flags}");
    let output = stack(&scene_dir(&dir), &out, &flags);
    assert_eq!(output.status.code(), Some(code), "{}", stderr(&output));
    assert_eq!(
        stderr(&output),
        format!("stopped at shot {shot} of 5: {reason}\n")
    );
    assert_eq!(files(&out), outputs(shot - 1));
    assert_eq!(rows(&out).len(), shot - 1);
}

#[test]
fn a_stack_past_the_high_end_stop_ends_there() {
    // The last shot lies 250 µm past the standard rail's 100 mm.
    assert_refused(
        "end_stop",
        "--subject-at 99.75",
        3,
        5,
        "the move ran into the high end stop",
    );
}

#[test]
fn a_full_card_ends_the_run() {
    assert_refused("card_full", "--card-free 2", 4, 3, "the card is full");
}

#[test]
fn an_empty_battery_ends_the_run() {
    // Enough for the way to the subject and two shots.
    assert_refused(
        "battery",
        "--battery-percent 0.08",
        5,
        3,
        "the battery is empty",
    );
}

#[test]
fn a_power_cut_loses_the_position() {
    assert_refused(
        "power_cut",
        "--power-cut-before 3",
        6,
        3,
        "the position is unknown until the rail is homed",
    );
}

#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_made_fails_the_run() {
    let dir = tmp_dir("no_folder");
    let out = dir.join("out");
    // A link into nowhere reads as absent and cannot be created.
    std::os::unix::fs::symlink(dir.join("nowhere/deeper"), &out).expect("link");
    let output = stack(&scene_dir(&dir), &out, "--start 0 --end 0 --step 0.25");
    let message = stderr(&output);
    assert_eq!(output.status.code(), Some(1), "{message}");
    assert!(
        message.starts_with(&format!("{}: ", out.display())),
        "{message}"
    );
}

#[test]
fn a_rail_that_is_not_homed_takes_no_shot() {
    assert_refused(
        "not_homed",
        "--not-homed",
        6,
        1,
        "the position is unknown until the rail is homed",
    );
}

#[test]
fn a_refused_move_ends_the_run() {
    assert_refused(
        "refused_move",
        "--refuse-move",
        7,
        1,
        "the rail refused the move",
    );
}

#[test]
fn a_misfire_ends_the_run() {
    assert_refused(
        "misfire",
        "--misfire",
        8,
        1,
        "the trigger failed and no shot was taken",
    );
}

#[test]
fn a_silent_rig_ends_the_run() {
    assert_refused("silent", "--no-answer", 9, 1, "the rail does not answer");
}

#[test]
fn a_stuck_axis_ends_the_run() {
    assert_refused(
        "stuck",
        "--stuck-axis",
        10,
        1,
        "the axis is stuck: the rail stands at 0 mm after a move to 49.5 mm",
    );
}
