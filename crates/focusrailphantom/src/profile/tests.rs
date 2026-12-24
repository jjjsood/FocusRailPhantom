use std::fs;

use super::*;

#[test]
fn shipped_profile_names_load_and_unknown_name_lists_them() {
    let rails = RailProfile::names();
    let cameras = CameraProfile::names();
    let turntables = TurntableProfile::names();
    assert!(rails.len() >= 3 && cameras.len() >= 3);
    assert_eq!(turntables, ["full-turn"]);
    for name in &rails {
        let profile = RailProfile::shipped(name).expect(name);
        assert!(!profile.description.is_empty(), "{name}");
    }
    for name in &cameras {
        let profile = CameraProfile::shipped(name).expect(name);
        assert!(!profile.description.is_empty(), "{name}");
    }
    for name in &turntables {
        let profile = TurntableProfile::shipped(name).expect(name);
        assert!(!profile.description.is_empty(), "{name}");
    }

    let unknown = [
        (RailProfile::shipped("no-such").map(drop), rails),
        (CameraProfile::shipped("no-such").map(drop), cameras),
        (TurntableProfile::shipped("no-such").map(drop), turntables),
    ];
    for (result, names) in unknown {
        let error = result.expect_err("an unknown name");
        assert!(
            matches!(&error, ProfileError::UnknownName { name, existing }
                if name == "no-such" && *existing == names),
            "{error:?}"
        );
        let message = error.to_string();
        for name in names.iter().chain(&["no-such"]) {
            assert!(message.contains(name), "{message}");
        }
    }
}

#[test]
fn profile_from_file_matches_shipped_and_unreadable_path_is_named() {
    let dir =
        std::env::temp_dir().join(format!("focusrailphantom-profiles-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("a temporary folder");
    for (name, text) in RAILS {
        let path = dir.join(format!("rail-{name}.toml"));
        fs::write(&path, text).expect("write a profile");
        let shipped = RailProfile::shipped(name).expect(name);
        assert_eq!(RailProfile::from_file(&path).expect(name), shipped);
        assert_eq!(RailProfile::from_toml("mine", text).expect(name), shipped);
    }
    for (name, text) in CAMERAS {
        let path = dir.join(format!("camera-{name}.toml"));
        fs::write(&path, text).expect("write a profile");
        let shipped = CameraProfile::shipped(name).expect(name);
        assert_eq!(CameraProfile::from_file(&path).expect(name), shipped);
        assert_eq!(CameraProfile::from_toml("mine", text).expect(name), shipped);
    }

    for (name, text) in TURNTABLES {
        let path = dir.join(format!("turntable-{name}.toml"));
        fs::write(&path, text).expect("write a profile");
        let shipped = TurntableProfile::shipped(name).expect(name);
        assert_eq!(TurntableProfile::from_file(&path).expect(name), shipped);
        assert_eq!(
            TurntableProfile::from_toml("mine", text).expect(name),
            shipped
        );
    }

    let missing = dir.join("missing.toml");
    let unread = [
        RailProfile::from_file(&missing).map(drop),
        CameraProfile::from_file(&missing).map(drop),
        TurntableProfile::from_file(&missing).map(drop),
    ];
    for result in unread {
        let error = result.expect_err("no such file");
        assert!(
            matches!(&error, ProfileError::Read { path, .. } if *path == missing),
            "{error:?}"
        );
        let message = error.to_string();
        assert!(
            message.contains(&missing.display().to_string()),
            "{message}"
        );
    }
    fs::remove_dir_all(&dir).expect("remove the temporary folder");
}

/// Loads a profile of one kind and drops it.
type Load = fn(&str, &str) -> Result<(), ProfileError>;

/// Each kind of profile: its shipped texts and how it loads one.
const KINDS: [(&[(&str, &str)], Load); 3] = [
    (&RAILS, |profile, text| {
        RailProfile::from_toml(profile, text).map(drop)
    }),
    (&CAMERAS, |profile, text| {
        CameraProfile::from_toml(profile, text).map(drop)
    }),
    (&TURNTABLES, |profile, text| {
        TurntableProfile::from_toml(profile, text).map(drop)
    }),
];

#[test]
fn missing_field_is_named_for_every_field() {
    for (shipped, load) in KINDS {
        for &(name, text) in shipped {
            let mut section = "top level";
            let mut fields = 0;
            for (number, line) in text.lines().enumerate() {
                if line.starts_with('[') {
                    section = line;
                }
                let Some((key, _)) = line.split_once('=').filter(|_| !line.starts_with('#')) else {
                    continue;
                };
                let key = key.trim();
                fields += 1;
                let cut: String = text
                    .lines()
                    .enumerate()
                    .filter(|&(i, _)| i != number)
                    .map(|(_, line)| format!("{line}\n"))
                    .collect();
                if key == "offered_exposures_s" {
                    let profile = CameraProfile::from_toml(name, &cut).expect("no list");
                    assert_eq!(profile.offered_exposures_s, None, "{name}");
                    continue;
                }
                if key == "flash_recycle_s" {
                    let profile = CameraProfile::from_toml(name, &cut).expect("no flash");
                    assert_eq!(profile.camera.flash_recycle_s, None, "{name}");
                    continue;
                }
                let message = load(name, &cut).expect_err(key).to_string();
                assert!(
                    message.starts_with(name)
                        && message.contains(&format!("`{key}`"))
                        && message.contains(section),
                    "{name} without {key}: {message}"
                );
            }
            assert!(fields > 0, "{name}");
        }
    }
}

/// `text` with the line of `key` replaced by `key = value`.
fn with(text: &str, key: &str, value: &str) -> String {
    let mut found = 0;
    let changed = text
        .lines()
        .map(|line| {
            if line.split_once('=').is_some_and(|(k, _)| k.trim() == key) {
                found += 1;
                format!("{key} = {value}\n")
            } else {
                format!("{line}\n")
            }
        })
        .collect();
    assert_eq!(found, 1, "{key}");
    changed
}

/// A shipped text that has the field at `path`, with the loader of its kind.
fn kind_of(path: &str) -> (&'static str, Load) {
    let [(rails, rail), (cameras, camera), (turntables, turntable)] = KINDS;
    if path == "offered_exposures_s" || path.starts_with("camera.") || path.starts_with("lens.") {
        let flash = shipped_text(cameras, "dslr-with-flash").expect("shipped");
        (flash, camera)
    } else if path.starts_with("turntable.") {
        (turntables[0].1, turntable)
    } else {
        (rails[0].1, rail)
    }
}

#[test]
fn out_of_range_field_reports_value_and_range() {
    const POSITIVE: &str = "must be a positive number";
    const NOT_NEGATIVE: &str = "must be a number that is not negative";
    const SECONDS: &str = "must be a number of seconds that is not negative";
    const AT_LEAST_MIN: &str = "must be a number of at least min_f_number";
    const FINITE: &str = "must be a finite angle";
    const LIST: &str = "must list at least one exposure time, all positive and in ascending order";
    // The smallest positive and negative numbers of an `f64`.
    const TINY: &str = "5e-324";
    const BELOW_ZERO: &str = "-5e-324";
    // A field, a value that loads, the values that do not, and why not.
    type Bound = (
        &'static str,
        &'static str,
        &'static [&'static str],
        &'static str,
    );
    const fn positive(path: &'static str) -> Bound {
        (path, TINY, &["0.0", BELOW_ZERO, "inf", "nan"], POSITIVE)
    }
    const fn not_negative(path: &'static str, reason: &'static str) -> Bound {
        (path, "0.0", &[BELOW_ZERO, "inf", "nan"], reason)
    }
    let bounds = [
        ("rail.step_nm", "1", &["0"][..], POSITIVE),
        positive("rail.top_speed_nm_per_s"),
        positive("rail.acceleration_nm_per_s2"),
        ("rail.backlash_nm", "0", &["-1"], "must not be negative"),
        not_negative("rail.settle_amplitude_nm", NOT_NEGATIVE),
        positive("rail.settle_time_constant_s"),
        (
            "shake_direction_rad",
            "-1.0",
            &["inf", "-inf", "nan"],
            FINITE,
        ),
        not_negative("camera.shutter_lag_s", SECONDS),
        (
            "camera.exposure_s",
            "0.01",
            &[BELOW_ZERO, "inf", "nan"],
            SECONDS,
        ),
        // The shipped list holds neither.
        (
            "camera.exposure_s",
            "0.01",
            &["0.0", "0.003"],
            "must be one of the offered exposure times",
        ),
        // 0.005 is the shipped exposure time.
        (
            "offered_exposures_s",
            "[0.005]",
            &[
                "[]",
                "[0.0, 0.005]",
                "[-0.005, 0.005]",
                "[0.01, 0.005]",
                "[nan, 0.005]",
                "[0.005, inf]",
            ],
            LIST,
        ),
        not_negative("camera.flash_recycle_s", SECONDS),
        (
            "camera.buffer_shots",
            "1",
            &["0"],
            "must hold at least one shot",
        ),
        not_negative("camera.write_s", SECONDS),
        not_negative("camera.battery_capacity", NOT_NEGATIVE),
        not_negative("camera.drain_per_shot", NOT_NEGATIVE),
        not_negative("camera.drain_per_s_awake", NOT_NEGATIVE),
        not_negative("camera.drain_per_s_asleep", NOT_NEGATIVE),
        not_negative("camera.sleep_after_s", SECONDS),
        not_negative("camera.wake_s", SECONDS),
        positive("lens.min_f_number"),
        // 2.8 equals this profile's min_f_number: the bound is inclusive.
        ("lens.max_f_number", "2.8", &["inf", "nan"], AT_LEAST_MIN),
        ("turntable.step_udeg", "1", &["0", "-1"], POSITIVE),
        positive("turntable.top_speed_udeg_per_s"),
        positive("turntable.acceleration_udeg_per_s2"),
        (
            "turntable.backlash_udeg",
            "0",
            &["-1"],
            "must not be negative",
        ),
        // The shipped limits are -90° and 270°, the microstep 1250 µdeg.
        (
            "turntable.low_limit_udeg",
            "269998750",
            &["270000000"],
            "must be below the high limit",
        ),
        (
            "turntable.high_limit_udeg",
            "-89998750",
            &["-89998751"],
            "must be at least one microstep above the low limit",
        ),
        // Up to here the travel from -90° fits an `i64`.
        (
            "turntable.high_limit_udeg",
            "9223372036764775807",
            &["9223372036764775808"],
            "plus the backlash, and the travel up to there, must fit in 64 bits",
        ),
    ];
    for (path, loads, refused, reason) in bounds {
        let (text, load) = kind_of(path);
        let key = path.rsplit('.').next().expect("a key");
        load("mine", &with(text, key, loads)).expect(path);
        for &bad in refused {
            let error = load("mine", &with(text, key, bad)).expect_err(path);
            assert!(
                matches!(&error, ProfileError::Invalid { profile, path: p, value, reason: r }
                    if profile == "mine" && p == path && value == bad && *r == reason),
                "{path} = {bad}: {error:?}"
            );
            assert_eq!(
                error.to_string(),
                format!("mine: {path} {reason}, not {bad}")
            );
        }
    }
}

/// The number, from 1, of the first line of `text` that starts with `start`.
fn line_of(text: &str, start: &str) -> usize {
    let found = text.lines().position(|line| line.starts_with(start));
    found.expect(start) + 1
}

#[test]
fn malformed_and_inconsistent_profiles_are_refused() {
    // An unknown key in each section.
    for (shipped, load) in KINDS {
        let text = shipped[0].1;
        let headers = text.lines().filter(|line| line.starts_with('['));
        for section in ["top level"].into_iter().chain(headers) {
            let after = match section {
                "top level" => line_of(text, "description"),
                header => line_of(text, header),
            };
            let mut lines: Vec<&str> = text.lines().collect();
            lines.insert(after, "extra = 1");
            let message = load("mine", &lines.join("\n"))
                .expect_err(section)
                .to_string();
            for part in [
                "unknown field `extra`",
                section,
                &format!("line {}", after + 1),
            ] {
                assert!(message.contains(part), "{part}: {message}");
            }
        }
    }

    // A value of the wrong type.
    for (path, value) in [
        ("rail.step_nm", "1.5"),
        ("rail.top_speed_nm_per_s", "\"fast\""),
        ("camera.buffer_shots", "-1"),
        ("lens.min_f_number", "\"wide\""),
        ("turntable.step_udeg", "1.5"),
        ("turntable.top_speed_udeg_per_s", "\"fast\""),
        ("turntable.acceleration_udeg_per_s2", "\"fast\""),
        ("turntable.backlash_udeg", "1.5"),
        ("turntable.low_limit_udeg", "1.5"),
        ("turntable.high_limit_udeg", "1.5"),
    ] {
        let (text, load) = kind_of(path);
        let (section, key) = path.split_once('.').expect("a section and a key");
        let message = load("mine", &with(text, key, value))
            .expect_err(path)
            .to_string();
        let line = format!("line {}", line_of(text, key));
        for part in ["invalid", &format!("[{section}]"), &line] {
            assert!(message.contains(part), "{path} = {value}: {message}");
        }
    }

    // Text that is no TOML.
    for (shipped, load) in KINDS {
        let text = shipped[0].1;
        for header in text.lines().filter(|line| line.starts_with('[')) {
            let open = header.trim_end_matches(']');
            let error = load("mine", &text.replace(header, open)).expect_err(open);
            assert!(matches!(error, ProfileError::Parse { .. }), "{error:?}");
            let line = format!("line {}", line_of(text, header));
            assert!(error.to_string().contains(&line), "{error}");
        }
    }

    // Values that do not fit each other.
    for (path, value) in [
        ("rail.low_stop_nm", "40000000"),
        ("rail.high_stop_nm", "624"),
        ("lens.max_f_number", "2.7"),
    ] {
        let (text, load) = kind_of(path);
        let key = path.rsplit('.').next().expect("a key");
        let error = load("mine", &with(text, key, value)).expect_err(path);
        assert!(
            matches!(&error, ProfileError::Invalid { path: p, .. } if p == path),
            "{path} = {value}: {error:?}"
        );
    }
    // One microstep of travel is enough.
    let (text, load) = kind_of("rail.high_stop_nm");
    load("mine", &with(text, "high_stop_nm", "625")).expect("one microstep");
}

#[test]
fn a_profile_may_carry_its_own_exposure_list() {
    let (text, load) = kind_of("offered_exposures_s");
    let own = with(text, "offered_exposures_s", "[0.005, 1, 2.5]");
    let profile = CameraProfile::from_toml("mine", &own).expect("a list");
    assert_eq!(profile.offered_exposures_s, Some(vec![0.005, 1.0, 2.5]));

    let message = load("mine", &with(text, "offered_exposures_s", "\"fast\""))
        .expect_err("no list")
        .to_string();
    let line = format!("line {}", line_of(text, "offered_exposures_s"));
    for part in ["invalid", "at the top level", &line] {
        assert!(message.contains(part), "{message}");
    }
}
