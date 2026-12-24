// SPDX-License-Identifier: GPL-3.0-only

use std::f64::consts::FRAC_PI_2;
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use super::*;
use crate::clock::VirtualClock;
use crate::rail::{Rail, RailParams};

const WIDTH: usize = 160;
const HEIGHT: usize = 96;
const FOCUS_M: f32 = 0.12;
const OPTICS: Optics = Optics {
    min_f_number: 2.8,
    max_f_number: 16.0,
};

/// Grey noise in blocks of two pixels.
fn noise(x: usize, y: usize) -> f32 {
    let mut v = (x as u32 / 2).wrapping_mul(73_856_093) ^ (y as u32 / 2).wrapping_mul(19_349_663);
    v ^= v >> 13;
    v = v.wrapping_mul(1_274_126_177);
    (v >> 16) as f32 / 65535.0
}

/// A 100 mm lens focused at 120 mm on a 4 mm sensor. The first and last rows
/// lie 4 mm before and behind the focus, which sets the travel; between them,
/// `depth` gives each column its plane.
fn scene(grey: impl Fn(usize, usize) -> f32, depth: impl Fn(usize) -> f32) -> Scene {
    let rgb = positions(WIDTH, HEIGHT)
        .map(|(x, y)| [grey(x, y); 3])
        .collect();
    let depth_m: Vec<f32> = positions(WIDTH, HEIGHT)
        .map(|(x, y)| match y {
            0 => FOCUS_M - 0.004,
            y if y == HEIGHT - 1 => FOCUS_M + 0.004,
            _ => depth(x),
        })
        .collect();
    Scene::new(WIDTH, HEIGHT, rgb, &depth_m, 100.0, 4.0, f64::from(FOCUS_M))
}

/// A textured plane 1 mm before the focus on the left, one 1 mm behind it on
/// the right.
fn two_planes() -> Scene {
    scene(noise, |x| if x < WIDTH / 2 { 0.119 } else { 0.121 })
}

fn settled(offset_nm: i64, f_number: f64) -> Shot {
    Shot {
        offset_nm,
        f_number,
        shake_nm: 0.0,
        shake_direction_rad: 0.0,
        focus_drifted: false,
    }
}

fn photo(scene: &Scene, shot: Shot) -> Photo {
    scene
        .photo(&OPTICS, &shot)
        .expect("a shot inside the range")
}

/// The photo's samples bit for bit.
fn bits(photo: &Photo) -> Vec<u32> {
    photo.rgb.iter().map(|v| v.to_bits()).collect()
}

/// The mean difference of horizontal neighbours in a window.
fn contrast(photo: &Photo, columns: Range<usize>) -> f32 {
    let rows = 30..66;
    let at = |x: usize, y: usize| photo.rgb[3 * (y * photo.width + x)];
    let count = rows.len() * columns.len();
    let sum: f32 = rows
        .flat_map(|y| columns.clone().map(move |x| (x, y)))
        .map(|(x, y)| (at(x + 1, y) - at(x, y)).abs())
        .sum();
    sum / count as f32
}

/// A dark left half and a bright right half on one plane 2 mm behind the focus.
fn edge() -> Scene {
    scene(
        |x, _| if x < WIDTH / 2 { 0.1 } else { 0.9 },
        |_| FOCUS_M + 0.002,
    )
}

/// The distance over which the edge rises from 10 % to 90 %, in pixels.
fn edge_width(photo: &Photo) -> f32 {
    let rows = 30..66;
    let profile: Vec<f32> = (20..=140)
        .map(|x| {
            let sum: f32 = rows
                .clone()
                .map(|y| photo.rgb[3 * (y * photo.width + x)])
                .sum();
            sum / rows.len() as f32
        })
        .collect();
    let (dark, bright) = (profile[0], profile[profile.len() - 1]);
    let crossing = |part: f32| {
        let level = dark + part * (bright - dark);
        let i = profile
            .iter()
            .position(|&v| v >= level)
            .expect("the edge rises");
        i as f32 - (profile[i] - level) / (profile[i] - profile[i - 1])
    };
    crossing(0.9) - crossing(0.1)
}

#[test]
fn aperture_scales_blur() {
    let scene = edge();
    let wide = edge_width(&photo(&scene, settled(-2_000_000, 2.8)));
    let narrow = edge_width(&photo(&scene, settled(-2_000_000, 8.0)));
    let ratio = wide / narrow;
    assert!(
        (2.0..3.6).contains(&ratio),
        "edge {wide} px at f/2.8, {narrow} px at f/8: ratio {ratio}, expected 2.86"
    );
}

fn shipped() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("scenes/cicindela_campestris_front")
}

/// The mean absolute difference over everything 48 px in from the edges.
fn interior_difference(photo: &Photo, reference: &[[f32; 3]]) -> f64 {
    const BAND: usize = 48;
    let columns = BAND..photo.width - BAND;
    let rows = BAND..photo.height - BAND;
    let count = 3 * columns.len() * rows.len();
    let sum: f64 = rows
        .flat_map(|y| columns.clone().map(move |x| y * photo.width + x))
        .flat_map(|i| (0..3).map(move |c| (i, c)))
        .map(|(i, c)| f64::from((photo.rgb[3 * i + c] - reference[i][c]).abs()))
        .sum();
    sum / count as f64
}

/// Against path-traced thin-lens pictures at rail offsets of -1.67, 0 and
/// +1.67 mm, the mean absolute difference 48 px in from the edges is 0.0048 to
/// 0.0057 at f/8 (0.010 to 0.014 to the pictures 0.83 mm before and after) and
/// 0.0081 to 0.0093 at f/4 (0.013 to 0.017).
#[test]
fn matches_thin_lens_references() {
    let dir = shipped();
    let scene = Scene::load(&dir).expect("the shipped scene");
    let meta: Value =
        serde_json::from_slice(&fs::read(dir.join("scene.json")).expect("scene.json"))
            .expect("scene.json is JSON");
    let magnification = scene.focal_mm / (1000.0 * scene.focus_m);
    let mut report = Vec::new();
    for stack in [15.6, 7.8] {
        let references: Vec<(i64, Vec<[f32; 3]>)> = meta["references"]
            .as_array()
            .expect("references")
            .iter()
            .filter(|r| r["f_number"].as_f64() == Some(stack))
            .map(|r| {
                let offset_m = r["rail_offset_m"].as_f64().expect("offset");
                let file = r["file"].as_str().expect("file name");
                let data = fs::read(dir.join(file)).expect("reference");
                let rgb = read_rgb16(&data, file, scene.width, scene.height).expect("reference");
                ((offset_m * 1e9).round() as i64, rgb)
            })
            .collect();
        assert_eq!(references.len(), 7, "the f/{stack} stack");
        // The references carry the working f-number, a lens is marked with
        // the one at infinity.
        let marked = stack / (1.0 + magnification);
        let shoot = |i: usize| photo(&scene, settled(references[i].0, marked));
        let difference = |photo: &Photo, i: usize| interior_difference(photo, &references[i].1);
        for i in [1, 3, 5] {
            let shot = shoot(i);
            let [before, own, after] = [i - 1, i, i + 1].map(|j| difference(&shot, j));
            let line = format!(
                "f/{stack} reference {i}: own {own:.5}, before {before:.5}, after {after:.5}"
            );
            println!("{line}");
            report.push((own < before && own < after, line));
        }
        if stack == 15.6 {
            let shot = shoot(4);
            let [wanted, one_off] = [4, 3].map(|j| difference(&shot, j));
            let line =
                format!("control, photo of reference 4: to 4 {wanted:.5}, to 3 {one_off:.5}");
            println!("{line}");
            report.push((wanted < one_off, line));
        }
    }
    assert!(report.iter().all(|(holds, _)| *holds), "{report:#?}");
}

#[test]
fn an_unrelated_surface_stays_out_of_a_silhouette() {
    // All grey: a square in focus before a far wall, and well away from it a
    // bright patch at a depth between the two.
    let square = |x: usize, y: usize| (30..70).contains(&x) && (28..68).contains(&y);
    let patch = |x: usize, y: usize| (130..150).contains(&x) && (38..58).contains(&y);
    let rgb = positions(WIDTH, HEIGHT)
        .map(|(x, y)| [if patch(x, y) { 0.9 } else { 0.1 }; 3])
        .collect();
    let depth_m: Vec<f32> = positions(WIDTH, HEIGHT)
        .map(|(x, y)| match () {
            () if y == 0 => FOCUS_M - 0.004,
            () if square(x, y) => FOCUS_M,
            () if patch(x, y) => FOCUS_M + 0.002,
            () => FOCUS_M + 0.003,
        })
        .collect();
    let scene = Scene::new(WIDTH, HEIGHT, rgb, &depth_m, 100.0, 4.0, f64::from(FOCUS_M));

    let taken = photo(&scene, settled(0, 2.8));
    let brightest = positions(WIDTH, HEIGHT)
        .filter(|&(x, _)| x < 100)
        .map(|(x, y)| taken.rgb[3 * (y * WIDTH + x)])
        .fold(0.0, f32::max);
    assert!(
        (brightest - 0.1).abs() < 0.001,
        "grey 0.1 turned {brightest} next to the square"
    );
}

#[test]
fn sharp_plane_follows_rail() {
    const STEP_NM: i64 = 500_000;
    let scene = two_planes();
    let offsets: Vec<i64> = (-5..=5).map(|k| k * STEP_NM).collect();
    let photos: Vec<Photo> = offsets
        .iter()
        .map(|&o| photo(&scene, settled(o, 4.0)))
        .collect();
    for (plane, columns, predicted_nm) in
        [("near", 20..60, -1_000_000), ("far", 100..140, 1_000_000)]
    {
        let sharpness: Vec<f32> = photos
            .iter()
            .map(|p| contrast(p, columns.clone()))
            .collect();
        let peak = (0..offsets.len())
            .max_by(|&a, &b| sharpness[a].total_cmp(&sharpness[b]))
            .expect("offsets");
        assert!(
            (offsets[peak] - predicted_nm).abs() <= STEP_NM,
            "{plane} plane sharpest at {} nm, predicted {predicted_nm}: {sharpness:?}",
            offsets[peak]
        );
        for side in [-1, 1] {
            let run: Vec<f32> = (0..=3)
                .map(|k| sharpness[peak.saturating_add_signed(side * k)])
                .collect();
            assert!(
                run.windows(2).all(|w| w[1] < w[0]),
                "{plane} plane does not blur steadily away from its peak: {run:?} of {sharpness:?}"
            );
        }
    }
}

#[test]
fn focus_drift_leaves_no_region_sharp() {
    let scene = two_planes();
    let (min_nm, max_nm) = scene.travel_nm();
    // Of windows side by side across the picture.
    let sharpest = |photo: &Photo| {
        (0..photo.width - 1)
            .step_by(20)
            .map(|x| contrast(photo, x..(x + 20).min(photo.width - 1)))
            .fold(0.0, f32::max)
    };
    for offset in [min_nm, min_nm / 2, 0, max_nm / 2, max_nm] {
        // The narrowest aperture, which blurs least.
        let shot = settled(offset, OPTICS.max_f_number);
        let sharp = photo(&scene, shot);
        let drifted = photo(
            &scene,
            Shot {
                focus_drifted: true,
                ..shot
            },
        );
        assert_eq!(
            (drifted.width, drifted.height, drifted.rgb.len()),
            (sharp.width, sharp.height, sharp.rgb.len())
        );
        let (left, best) = (sharpest(&drifted), sharpest(&sharp));
        assert!(
            left < best / 10.0,
            "at {offset} nm: {left} drifted, {best} undrifted"
        );
    }
}

#[test]
fn focus_drift_changes_only_the_blur() {
    // Through a pinhole every blur stays under a pixel, so anything else that
    // differed between the two photos would show.
    let pinhole = Optics {
        min_f_number: 1e6,
        max_f_number: 1e6,
    };
    let scene = two_planes();
    // Off the reference position, with a smear above half a pixel.
    let shot = Shot {
        shake_nm: 60_000.0,
        shake_direction_rad: 0.7,
        ..settled(3_000_000, 1e6)
    };
    let take = |focus_drifted| {
        let shot = Shot {
            focus_drifted,
            ..shot
        };
        scene
            .photo(&pinhole, &shot)
            .expect("a shot inside the range")
    };
    assert_eq!(bits(&take(true)), bits(&take(false)));
}

#[test]
fn settling_blur_grows_with_amplitude() {
    let params = RailParams {
        step_nm: 1_000,
        top_speed_nm_per_s: 5e6,
        acceleration_nm_per_s2: 5e7,
        backlash_nm: 0,
        low_stop_nm: -5_000_000,
        high_stop_nm: 5_000_000,
        settle_amplitude_nm: 200_000.0,
        settle_time_constant_s: 0.1,
    };
    let clock = Arc::new(VirtualClock::new());
    let rail = Rail::new(params, Arc::clone(&clock)).expect("a rail");
    rail.move_to(1_000_000).expect("inside the travel");
    let at_halt = rail.residual_amplitude_nm();
    clock.advance(Duration::from_millis(100));
    let soon = rail.residual_amplitude_nm();
    clock.advance(Duration::from_secs(2));
    let late = rail.residual_amplitude_nm();

    let shaken = |shake_nm, shake_direction_rad| Shot {
        shake_nm,
        shake_direction_rad,
        ..settled(1_000_000, 4.0)
    };
    let scene = two_planes();
    let still = photo(&scene, shaken(0.0, 0.0));
    assert_eq!(bits(&photo(&scene, shaken(late, 0.0))), bits(&still));
    let sharpness = |shake_nm| contrast(&photo(&scene, shaken(shake_nm, 0.0)), 100..140);
    let [settled_one, shorter_swing, longer_swing] = [late, soon, at_halt].map(sharpness);
    assert!(
        longer_swing < shorter_swing && shorter_swing < settled_one,
        "contrast {settled_one}, {shorter_swing} at {soon} nm, {longer_swing} at {at_halt} nm"
    );

    // Half a pixel is 25 um / 2 on the sensor, 15 um at the subject.
    assert_eq!(bits(&photo(&scene, shaken(14_900.0, 0.0))), bits(&still));
    assert_ne!(bits(&photo(&scene, shaken(15_100.0, 0.0))), bits(&still));

    // The smear follows its direction: along an edge it changes nothing.
    let scene = edge();
    let width = |shake_nm, direction| edge_width(&photo(&scene, shaken(shake_nm, direction)));
    let sharp = width(0.0, 0.0);
    let across = width(at_halt, 0.0);
    let along = width(at_halt, FRAC_PI_2);
    assert!(
        across > sharp + 1.0 && (along - sharp).abs() < 0.01,
        "edge {sharp} px still, {across} px smeared across it, {along} px along it"
    );
}

#[test]
fn mid_move_shot_smears_by_travel() {
    let exposure = Duration::from_millis(10);
    let scene = two_planes();
    let shaken = |residual_nm, velocity| Shot {
        shake_nm: Shot::shake_nm(residual_nm, velocity, exposure),
        ..settled(1_000_000, 4.0)
    };
    let still = photo(&scene, settled(1_000_000, 4.0));
    assert_eq!(bits(&photo(&scene, shaken(0.0, 0.0))), bits(&still));
    // 5 mm/s for 10 ms is 50 um, above the 15 um of half a pixel.
    let moving = photo(&scene, shaken(0.0, 5e6));
    assert!(contrast(&moving, 100..140) < contrast(&still, 100..140));
    assert_eq!(bits(&photo(&scene, shaken(0.0, -5e6))), bits(&moving));
    // The larger of the two counts.
    assert_eq!(Shot::shake_nm(80_000.0, 5e6, exposure), 80_000.0);
    assert_eq!(Shot::shake_nm(1_000.0, -5e6, exposure), 50_000.0);
}

#[test]
fn photo_is_deterministic() {
    let scene = two_planes();
    // Off the rail's microsteps, with a smear above half a pixel.
    let shot = Shot {
        shake_nm: 60_000.0,
        shake_direction_rad: 0.7,
        ..settled(1_234_567, 4.0)
    };
    assert_eq!(bits(&photo(&scene, shot)), bits(&photo(&scene, shot)));
}

/// Writes a black RGB PNG of the given size and depth.
fn write_png(path: &Path, width: u32, height: u32, depth: png::BitDepth) {
    let file = fs::File::create(path).expect("create the PNG");
    let mut encoder = png::Encoder::new(file, width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(depth);
    let mut writer = encoder.write_header().expect("PNG header");
    writer
        .write_image_data(&vec![0; (width * height) as usize * 3 * depth as usize / 8])
        .expect("PNG data");
}

#[test]
fn shipped_scene_by_name() {
    assert_eq!(Scene::names(), ["cicindela_campestris_front"]);
    let scene = Scene::shipped(Scene::names()[0]).expect("the shipped scene");
    let (min_nm, max_nm) = scene.travel_nm();
    assert!(min_nm < 0 && 0 < max_nm, "{min_nm} to {max_nm}");

    for offset in [min_nm, max_nm] {
        scene
            .photo(&OPTICS, &settled(offset, 8.0))
            .expect("a shot at the end of the travel");
    }
    for offset in [min_nm - 1, max_nm + 1] {
        let e = scene
            .photo(&OPTICS, &settled(offset, 8.0))
            .expect_err("refused");
        assert!(matches!(e, PhotoError::Offset { .. }), "{e}");
    }
}

#[test]
fn shipped_scene_equals_its_folder() {
    for name in Scene::names() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("scenes");
        let folder = Scene::load(dir.join(name)).expect("the scene folder");
        let shipped = Scene::shipped(name).expect("the shipped scene");
        assert_eq!(shipped.width, folder.width, "{name}");
        assert_eq!(shipped.height, folder.height, "{name}");
        assert_eq!(shipped.travel_nm, folder.travel_nm, "{name}");
        assert_eq!(shipped.focal_mm, folder.focal_mm, "{name}");
        assert_eq!(shipped.sensor_width_mm, folder.sensor_width_mm, "{name}");
        assert_eq!(shipped.focus_m, folder.focus_m, "{name}");
        assert!(shipped.rgb == folder.rgb, "{name}: RGB samples differ");
        assert!(
            shipped.inverse_depth == folder.inverse_depth,
            "{name}: inverse depths differ"
        );
    }
}

#[test]
fn embedded_scene_names_its_embedded_files() {
    for scene in &SCENES {
        let meta: Value = serde_json::from_slice(scene.json).expect("scene.json is JSON");
        for (key, (file, _)) in [("/image/file", scene.image), ("/depth/file", scene.depth)] {
            let named = meta.pointer(key).and_then(Value::as_str);
            assert_eq!(named, Some(file), "{}: {key}", scene.name);
        }
    }
}

#[test]
fn unknown_scene_name_lists_the_shipped_ones() {
    let e = Scene::shipped("stag_beetle").expect_err("no such scene");
    assert_eq!(e.item, "stag_beetle");
    for name in Scene::names() {
        assert!(e.problem.contains(name), "{e}");
    }
}

#[test]
fn refuses_out_of_range_and_broken_scene() {
    let scene = Scene::load(shipped()).expect("the shipped scene");
    let refused = |optics: Optics, shot: Shot| scene.photo(&optics, &shot).expect_err("refused");

    for offset in [-10_000_000, 50_000_000] {
        let e = refused(OPTICS, settled(offset, 8.0));
        assert!(
            matches!(e, PhotoError::Offset { offset_nm, min_nm, max_nm }
                if offset_nm == offset && min_nm < 0 && max_nm > 0),
            "{e}"
        );
        assert!(e.to_string().contains(&offset.to_string()), "{e}");
    }
    for number in [2.0, 22.0, f64::NAN] {
        let e = refused(OPTICS, settled(0, number));
        assert!(
            matches!(e, PhotoError::FNumber { f_number, min_f_number: 2.8, max_f_number: 16.0 }
                if f_number.to_bits() == number.to_bits()),
            "{e}"
        );
    }
    for shake in [f64::NAN, f64::INFINITY, -1.0] {
        let shot = Shot {
            shake_nm: shake,
            ..settled(0, 8.0)
        };
        let e = refused(OPTICS, shot);
        assert!(
            matches!(e, PhotoError::Shake { shake_nm } if shake_nm.to_bits() == shake.to_bits()),
            "{e}"
        );
    }
    let shot = Shot {
        shake_direction_rad: f64::NAN,
        ..settled(0, 8.0)
    };
    let e = refused(OPTICS, shot);
    assert!(matches!(e, PhotoError::Direction { .. }), "{e}");
    for (min_f_number, max_f_number, named) in [
        (0.0, 16.0, "min_f_number"),
        (-2.8, 16.0, "min_f_number"),
        (16.0, 2.8, "max_f_number"),
    ] {
        let optics = Optics {
            min_f_number,
            max_f_number,
        };
        let e = refused(optics, settled(0, 8.0));
        assert!(
            matches!(e, PhotoError::Optics { field, .. } if field == named),
            "{e}"
        );
    }

    let dir = std::env::temp_dir().join(format!("focusrailphantom-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("create the folder");
    // Loads a fresh copy of the scene after `damage` and names what it refused.
    let broken = |damage: &dyn Fn(&Path), item: &str, problem: &str| {
        for name in ["scene.json", "image.png", "depth.f32"] {
            fs::copy(shipped().join(name), dir.join(name)).expect("copy the scene");
        }
        damage(&dir);
        let e = Scene::load(&dir).expect_err(item);
        assert_eq!(e.item, item, "{e}");
        assert!(e.problem.contains(problem), "{e}");
    };
    let edit_json = |dir: &Path, edit: fn(&mut Value)| {
        let path = dir.join("scene.json");
        let mut meta: Value = serde_json::from_slice(&fs::read(&path).expect("scene.json"))
            .expect("scene.json is JSON");
        edit(&mut meta);
        fs::write(path, meta.to_string()).expect("write scene.json");
    };
    let edit_depth = |dir: &Path, edit: fn(&mut Vec<u8>)| {
        let path = dir.join("depth.f32");
        let mut bytes = fs::read(&path).expect("depth.f32");
        edit(&mut bytes);
        fs::write(path, bytes).expect("write depth.f32");
    };
    broken(
        &|dir| {
            edit_json(dir, |meta| {
                let camera = meta["camera"].as_object_mut().expect("camera");
                camera.remove("focal_mm");
            })
        },
        "camera.focal_mm",
        "missing",
    );
    broken(
        &|dir| edit_json(dir, |meta| meta["camera"]["focus_m"] = 0.into()),
        "camera.focus_m",
        "positive",
    );
    // Each system words a missing file its own way; the number is the same.
    broken(
        &|dir| fs::remove_file(dir.join("image.png")).expect("remove"),
        "image.png",
        "os error 2",
    );
    broken(
        &|dir| edit_depth(dir, |bytes| bytes.truncate(bytes.len() - 4)),
        "depth.f32",
        "2457596 bytes",
    );
    broken(
        &|dir| write_png(&dir.join("image.png"), 960, 640, png::BitDepth::Eight),
        "image.png",
        "960x640 16-bit RGB",
    );
    broken(
        &|dir| write_png(&dir.join("image.png"), 640, 960, png::BitDepth::Sixteen),
        "image.png",
        "960x640 16-bit RGB",
    );
    broken(
        &|dir| {
            edit_depth(dir, |bytes| {
                bytes[..4].copy_from_slice(&f32::NAN.to_le_bytes())
            })
        },
        "depth.f32",
        "NaN",
    );
    fs::remove_dir_all(&dir).expect("remove the folder");
}
