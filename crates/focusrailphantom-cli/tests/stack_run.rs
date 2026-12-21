// SPDX-License-Identifier: GPL-3.0-only

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use common::{
    HEIGHT, WIDTH, file_url, files, outputs, png_size, rows, scene_dir, stack, stderr, text,
    tmp_dir,
};
use focusrailphantom::image::Scene;
use focusrailphantom::profile::{CameraProfile, RailProfile};

/// Asserts that `out` holds `shots` photos of the given size, their records in
/// shot order, and nothing else.
fn assert_stack(out: &Path, shots: usize, width: u32, height: u32) {
    let names = outputs(shots);
    assert_eq!(files(out), names);

    let rows = rows(out);
    assert_eq!(rows.len(), shots);
    for (i, (row, photo)) in rows.iter().zip(&names).enumerate() {
        assert_eq!(row[0], (i + 1).to_string());
        assert_eq!(&row[1], photo);
        assert_eq!(png_size(&out.join(photo)), (width, height), "{photo}");
    }
}

/// A time of the timing file.
fn time(field: &str) -> Duration {
    let (seconds, nanos) = field.split_once('.').expect("seconds and nanoseconds");
    assert_eq!(nanos.len(), 9, "{field}");
    Duration::new(
        seconds.parse().expect("seconds"),
        nanos.parse().expect("nanoseconds"),
    )
}

/// Asserts the order of the times in `out`'s records, for a stack shot with
/// `camera` after `settle`. Returns how often a shot had to wait for more than
/// its move and the settle wait.
fn assert_timing(out: &Path, camera: &str, settle: Duration) -> usize {
    let camera = CameraProfile::shipped(camera)
        .expect("a shipped camera")
        .camera;
    let lag = Duration::from_secs_f64(camera.shutter_lag_s);
    let exposure = Duration::from_secs_f64(camera.exposure_s);
    // move start, move end, fire, exposure start, exposure end
    let shots: Vec<[Duration; 5]> = rows(out)
        .iter()
        .map(|row| std::array::from_fn(|i| time(&row[4 + i])))
        .collect();
    for pair in shots.windows(2) {
        for i in [0, 1, 2, 4] {
            assert!(pair[0][i] <= pair[1][i], "{out:?}: {pair:?}");
        }
    }
    let mut waited = 0;
    for [move_start, move_end, fire, exposure_start, exposure_end] in shots {
        assert!(move_start <= move_end, "{out:?}");
        assert!(fire >= move_end + settle, "{out:?}: fired at {fire:?}");
        assert_eq!(exposure_start, fire + lag, "{out:?}");
        assert_eq!(exposure_end, fire + lag + exposure, "{out:?}");
        waited += usize::from(fire > move_end + settle);
    }
    waited
}

#[test]
fn every_shipped_pair_writes_one_photo_and_record_per_shot() {
    let dir = tmp_dir("shipped_pairs");
    let scene = scene_dir(&dir);
    // The last stack's quotient is 2.999... in floating point.
    let stacks = [
        ("--start -0.5 --end 0.5 --step 0.25", 5),
        ("--start -0.5 --end 0.5 --step 0.3", 4),
        ("--start -0.15 --end 0.15 --step 0.1", 4),
    ];
    let mut case = 0;
    for rail in RailProfile::names() {
        for camera in CameraProfile::names() {
            let (range, shots) = stacks[case % stacks.len()];
            case += 1;
            let out = dir.join(format!("{rail}-{camera}"));
            let flags = format!("--rail {rail} --camera {camera} {range}");
            let output = stack(&scene, &out, &flags);
            assert!(output.status.success(), "{flags}: {}", stderr(&output));
            assert_stack(&out, shots, WIDTH, HEIGHT);
            let waited = assert_timing(&out, camera, Duration::from_secs(1));
            // Every shot after the first waits for the flash to recharge.
            if camera == "dslr-with-flash" {
                assert_eq!(waited, shots - 1, "{flags}");
            }
        }
    }
    assert_eq!(case, 9);
}

#[test]
fn the_shipped_scene_is_picked_by_name() {
    let dir = tmp_dir("shipped_scene");
    let name = Scene::names()[0];
    let out = dir.join("out");
    let output = stack(Path::new(name), &out, "--start -0.1 --end 0.1 --step 0.2");
    assert!(output.status.success(), "{}", stderr(&output));
    assert_stack(&out, 2, 960, 640);
}

#[test]
fn the_same_command_writes_the_same_bytes() {
    let dir = tmp_dir("same_bytes");
    let scene = scene_dir(&dir);
    let [first, second] = ["first", "second"].map(|name| {
        let out = dir.join(name);
        // No settle wait, so the photos are smeared.
        let output = stack(
            &scene,
            &out,
            "--start -0.5 --end 0.5 --step 0.25 --settle 0",
        );
        assert!(output.status.success(), "{}", stderr(&output));
        out
    });
    assert_eq!(files(&first), files(&second));
    assert_eq!(files(&first).len(), 6);
    for name in files(&first) {
        let read = |dir: &Path| fs::read(dir.join(&name)).expect("read");
        assert_eq!(read(&first), read(&second), "{name}");
    }
}

#[test]
fn a_longer_settle_wait_records_a_smaller_swing() {
    let dir = tmp_dir("settle");
    let scene = scene_dir(&dir);
    let [unsettled, settled, longer] = ["0", "2", "4"].map(|settle| {
        let out = dir.join(settle);
        let flags = format!("--start -0.5 --end 0.5 --step 0.25 --settle {settle}");
        let output = stack(&scene, &out, &flags);
        assert!(output.status.success(), "{}", stderr(&output));
        out
    });
    let residuals = |out: &Path| -> Vec<f64> {
        rows(out)
            .iter()
            .map(|row| row[9].parse().expect("a residual"))
            .collect()
    };
    let pairs = residuals(&unsettled).into_iter().zip(residuals(&settled));
    for (shot, (early, late)) in (1..).zip(pairs) {
        assert!(early > late, "shot {shot}: {early} nm and {late} nm");
        let name = format!("shot_{shot:04}.png");
        let read = |dir: &Path| fs::read(dir.join(&name)).expect("read");
        assert_ne!(read(&unsettled), read(&settled), "{name}");
        assert_eq!(read(&settled), read(&longer), "{name}");
    }
}

const SCENE_URL: &str = "FOCUSRAILPHANTOM_SCENE_URL";

/// Puts the program into `dir`, linked rather than copied: a copy still open for
/// writing in another test's child process cannot be run.
fn program_in(dir: &Path) -> PathBuf {
    let name = format!("focusrailphantom-cli{}", std::env::consts::EXE_SUFFIX);
    fs::create_dir_all(dir).expect("create the program's folder");
    let program = dir.join(name);
    fs::hard_link(env!("CARGO_BIN_EXE_focusrailphantom-cli"), &program).expect("link the program");
    // The program names its own folder with symbolic links followed.
    if cfg!(unix) {
        fs::canonicalize(program).expect("the program's path")
    } else {
        program
    }
}

/// Runs a stack of five shots of the default scene with the program at
/// `program`, downloading from `url` if it is given.
fn stack_by_default(program: &Path, out: &Path, url: Option<&str>) -> Output {
    let mut command = Command::new(program);
    command
        .args(["--start", "-0.5", "--end", "0.5", "--step", "0.25", "--out"])
        .arg(text(out))
        .env_remove(SCENE_URL);
    if let Some(url) = url {
        command.env(SCENE_URL, url);
    }
    command.output().expect("run the program")
}

#[test]
fn a_scene_beside_the_program_is_read_first() {
    let dir = tmp_dir("scene_beside");
    let program = program_in(&dir.join("program"));
    let scenes = dir.join("program/scenes");
    fs::create_dir(&scenes).expect("create the folder");
    fs::rename(scene_dir(&dir), scenes.join(Scene::names()[0])).expect("place the scene");

    let out = dir.join("out");
    let output = stack_by_default(&program, &out, None);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_stack(&out, 5, WIDTH, HEIGHT);
}

/// A folder to download from, holding the small scene with its licence files
/// under the shipped scene's name.
fn scene_source(dir: &Path) -> PathBuf {
    let source = dir.join("source");
    let scene = source.join(Scene::names()[0]);
    fs::create_dir_all(&source).expect("create the source folder");
    fs::rename(scene_dir(dir), &scene).expect("place the scene");
    fs::write(scene.join("LICENSE"), "licence").expect("write LICENSE");
    fs::write(scene.join("ATTRIBUTION.txt"), "credit").expect("write ATTRIBUTION.txt");
    source
}

const DOWNLOADED: [&str; 5] = [
    "ATTRIBUTION.txt",
    "LICENSE",
    "depth.f32",
    "image.png",
    "scene.json",
];

#[test]
fn a_missing_scene_is_downloaded_beside_the_program() {
    let dir = tmp_dir("scene_download");
    let program = program_in(&dir.join("program"));
    let source = scene_source(&dir);
    let url = file_url(&source);
    let beside = dir.join("program/scenes");

    let out = dir.join("first");
    let output = stack_by_default(&program, &out, Some(&url));
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stderr(&output).contains(&url), "{}", stderr(&output));
    assert_stack(&out, 5, WIDTH, HEIGHT);
    assert_eq!(files(&beside), [Scene::names()[0]]);
    assert_eq!(files(&beside.join(Scene::names()[0])), DOWNLOADED);

    fs::remove_dir_all(&source).expect("remove the source");
    let out = dir.join("second");
    let output = stack_by_default(&program, &out, Some(&url));
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stderr(&output), "");
    assert_stack(&out, 5, WIDTH, HEIGHT);
}

/// Asserts that a download which did not work out ends the run with the cause
/// and with what it takes to fetch the scene by hand.
#[track_caller]
fn assert_instructions(output: &Output, cause: &str, url: &str, program: &Path) {
    let message = stderr(output);
    assert_eq!(output.status.code(), Some(2), "{message}");
    assert!(message.contains("error: --scene: "), "{message}");
    assert!(message.contains(cause), "{cause}: {message}");
    let name = Scene::names()[0];
    for file in DOWNLOADED {
        let address = format!("{url}/{name}/{file}");
        assert!(message.contains(&address), "{address}: {message}");
    }
    let folder = program.with_file_name("scenes").join(name);
    assert!(message.contains(text(&folder)), "{message}");
    assert!(message.contains("--scene <folder>"), "{message}");
}

#[test]
fn a_failed_download_leaves_nothing_and_explains() {
    for (label, file, content, cause) in [
        ("a file is missing", "depth.f32", None, "curl: (37)"),
        ("no scene", "image.png", Some("text"), "image.png: "),
    ] {
        let dir = tmp_dir(&format!("scene_failed_{file}"));
        let program = program_in(&dir.join("program"));
        let source = scene_source(&dir);
        let broken = source.join(Scene::names()[0]).join(file);
        match content {
            Some(content) => fs::write(&broken, content).expect("break the file"),
            None => fs::remove_file(&broken).expect("remove the file"),
        }
        let url = file_url(&source);

        let out = dir.join("out");
        let output = stack_by_default(&program, &out, Some(&url));
        assert_instructions(&output, cause, &url, &program);
        assert!(!out.exists(), "{label}");
        assert_eq!(files(&dir.join("program")).len(), 1, "{label}");
    }
}

#[cfg(unix)]
#[test]
fn an_unwritable_program_folder_explains() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tmp_dir("scene_unwritable");
    let folder = dir.join("program");
    let program = program_in(&folder);
    let url = file_url(&scene_source(&dir));
    let mode = |mode| {
        fs::set_permissions(&folder, fs::Permissions::from_mode(mode)).expect("set the mode");
    };

    mode(0o555);
    let out = dir.join("out");
    let output = stack_by_default(&program, &out, Some(&url));
    mode(0o755);
    assert_instructions(&output, "Permission denied", &url, &program);
    assert!(!out.exists());
    assert_eq!(files(&folder).len(), 1);
}
