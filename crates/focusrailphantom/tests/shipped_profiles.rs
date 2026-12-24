//! Every shipped profile drives a working model.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use focusrailphantom::camera::Camera;
use focusrailphantom::clock::VirtualClock;
use focusrailphantom::image::{Scene, Shot};
use focusrailphantom::profile::{CameraProfile, RailProfile, TurntableProfile};
use focusrailphantom::rail::{Rail, Side};
use focusrailphantom::turntable::{Turntable, TurntableError};

#[test]
fn shipped_profiles_build_working_models() {
    let rails: Vec<RailProfile> = RailProfile::names()
        .into_iter()
        .map(|name| RailProfile::shipped(name).expect(name))
        .collect();
    for profile in &rails {
        let params = profile.rail;
        let rail = Rail::new(params, Arc::new(VirtualClock::new())).expect("rail");
        for target in [params.high_stop_nm, params.low_stop_nm] {
            let what = &profile.description;
            assert_eq!(rail.move_to(target), Ok(()), "{what}: {target}");
            assert_eq!(rail.counted_position_nm(), Some(target), "{what}");
        }
    }

    let scene = Path::new(env!("CARGO_MANIFEST_DIR")).join("scenes/cicindela_campestris_front");
    let scene = Scene::load(scene).expect("the shipped scene");
    let names = CameraProfile::names();
    assert!(!rails.is_empty() && !names.is_empty());
    for (i, name) in names.into_iter().enumerate() {
        let profile = CameraProfile::shipped(name).expect(name);
        let camera = Camera::new(profile.camera, Arc::new(VirtualClock::new())).expect("camera");
        let capture = camera.fire().expect("the first shot");
        assert_eq!(
            capture.exposure_end - capture.exposure_start,
            Duration::from_secs_f64(profile.camera.exposure_s),
            "{name}"
        );

        // Each lens with one of the rails, unsettled.
        let rail = &rails[i % rails.len()];
        let shot = Shot {
            offset_nm: 0,
            f_number: profile.lens.min_f_number,
            shake_nm: rail.rail.settle_amplitude_nm,
            shake_direction_rad: rail.shake_direction_rad,
        };
        let photo = scene.photo(&profile.lens, &shot).expect(name);
        // The scene's resolution.
        assert_eq!((photo.width, photo.height), (960, 640), "{name}");
        assert_eq!(photo.rgb.len(), 960 * 640 * 3, "{name}");
    }
}

#[test]
fn shipped_turntable_reaches_its_angles_and_stops_at_its_high_limit() {
    const DEGREE: i64 = 1_000_000;
    let params = TurntableProfile::shipped("full-turn")
        .expect("shipped")
        .turntable;
    assert_eq!(params.top_speed_udeg_per_s, 180e6);
    assert_eq!(DEGREE % params.step_udeg, 0);

    let turntable = Turntable::new(params, Arc::new(VirtualClock::new())).expect("turntable");
    assert_eq!(turntable.counted_position_udeg(), Some(-90 * DEGREE));
    for degrees in [-90, 0, 180, -45, 270] {
        let target = degrees * DEGREE;
        assert_eq!(turntable.move_to(target), Ok(()), "{degrees}°");
        assert_eq!(
            turntable.counted_position_udeg(),
            Some(target),
            "{degrees}°"
        );
        assert_eq!(turntable.table_udeg(), target, "{degrees}°");
    }
    assert_eq!(
        turntable.move_to(300 * DEGREE),
        Err(TurntableError::Limit(Side::High))
    );
    assert_eq!(turntable.counted_position_udeg(), Some(270 * DEGREE));
}

/// The third-stop series from 1/8000 s to 30 s.
fn third_stops() -> Vec<Duration> {
    let fractions = [
        8000, 6400, 5000, 4000, 3200, 2500, 2000, 1600, 1250, 1000, 800, 640, 500, 400, 320, 250,
        200, 160, 125, 100, 80, 60, 50, 40, 30, 25, 20, 15, 13, 10, 8, 6, 5, 4,
    ];
    let seconds = [
        0.3, 0.4, 0.5, 0.6, 0.8, 1.0, 1.3, 1.6, 2.0, 2.5, 3.2, 4.0, 5.0, 6.0, 8.0, 10.0, 13.0,
        15.0, 20.0, 25.0, 30.0,
    ];
    fractions
        .into_iter()
        .map(|denominator| 1.0 / f64::from(denominator))
        .chain(seconds)
        .map(Duration::from_secs_f64)
        .collect()
}

#[test]
fn shipped_cameras_offer_the_third_stop_series() {
    let expected = third_stops();
    assert_eq!(expected.len(), 55);
    for name in CameraProfile::names() {
        let profile = CameraProfile::shipped(name).expect(name);
        let list = profile.offered_exposures_s.expect(name);
        let start = Duration::from_secs_f64(profile.camera.exposure_s);
        for time in [expected[0], expected[27], expected[54]] {
            let camera =
                Camera::new(profile.camera, Arc::new(VirtualClock::new())).expect("camera");
            camera.offer_exposures(&list).expect(name);
            assert_eq!(camera.offered_exposures(), expected, "{name}");
            assert!(camera.offered_exposures().contains(&start), "{name}");
            camera.set_exposure(time).expect(name);
            let capture = camera.fire().expect("the first shot");
            assert_eq!(
                capture.exposure_end - capture.exposure_start,
                time,
                "{name}"
            );
        }
    }
}
