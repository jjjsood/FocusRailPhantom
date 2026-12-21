// SPDX-License-Identifier: GPL-3.0-only

mod common;

use std::fs::{self, File};
use std::io::BufReader;
use std::path::Path;
use std::time::Duration;

use common::{HEIGHT, WIDTH, files, rows, scene_dir, stack, stderr, tmp_dir};
use focusrailphantom::image::Scene;
use focusrailphantom::profile::{CameraProfile, RailProfile};

/// Asserts that `out` holds `shots` photos of the given size, their records in
/// shot order, and nothing else.
fn assert_stack(out: &Path, shots: usize, width: u32, height: u32) {
    let photos: Vec<String> = (1..=shots).map(|n| format!("shot_{n:04}.png")).collect();
    let mut expected = photos.clone();
    expected.push("timing.csv".to_owned());
    assert_eq!(files(out), expected);

    let rows = rows(out);
    assert_eq!(rows.len(), shots);
    for (i, (row, photo)) in rows.iter().zip(&photos).enumerate() {
        assert_eq!(row[0], (i + 1).to_string());
        assert_eq!(&row[1], photo);
        let file = File::open(out.join(photo)).expect("open the photo");
        let reader = png::Decoder::new(BufReader::new(file))
            .read_info()
            .expect("a PNG");
        let info = reader.info();
        assert_eq!((info.width, info.height), (width, height), "{photo}");
        assert_eq!(
            (info.color_type, info.bit_depth),
            (png::ColorType::Rgb, png::BitDepth::Sixteen),
            "{photo}"
        );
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
