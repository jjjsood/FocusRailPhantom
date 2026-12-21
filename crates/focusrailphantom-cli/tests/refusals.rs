// SPDX-License-Identifier: GPL-3.0-only

mod common;

use common::{files, rows, scene_dir, stack, stderr, tmp_dir};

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
    let mut expected: Vec<String> = (1..shot).map(|n| format!("shot_{n:04}.png")).collect();
    expected.push("timing.csv".to_owned());
    assert_eq!(files(&out), expected);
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
