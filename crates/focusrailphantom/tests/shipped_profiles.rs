//! Every shipped profile drives a working model.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use focusrailphantom::camera::Camera;
use focusrailphantom::clock::VirtualClock;
use focusrailphantom::image::{Scene, Shot};
use focusrailphantom::profile::{CameraProfile, RailProfile};
use focusrailphantom::rail::Rail;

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
