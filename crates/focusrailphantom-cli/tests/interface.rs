// SPDX-License-Identifier: GPL-3.0-only

mod common;

use std::fs;
use std::io::Read;
use std::net::TcpListener;
use std::thread;
use std::time::Duration;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use common::{Client, run, scene_dir, serve, stderr, text, tmp_dir};
use focusrailphantom::image::{Scene, Shot};
use focusrailphantom::profile::{CameraProfile, RailProfile};
use serde_json::{Value, json};

const MM: i64 = 1_000_000;

/// The reply, asserted to be `ok`.
#[track_caller]
fn ok(reply: Value) -> Value {
    assert_eq!(reply["type"], "ok", "{reply}");
    reply
}

/// The reply, asserted to be an error of `code`.
#[track_caller]
fn refused(reply: Value, code: &str) -> Value {
    assert_eq!(reply["type"], "error", "{reply}");
    assert_eq!(reply["code"], code, "{reply}");
    assert!(reply["detail"].is_string(), "{reply}");
    reply
}

fn number(value: &Value) -> f64 {
    value
        .as_f64()
        .unwrap_or_else(|| panic!("no number: {value}"))
}

fn integer(value: &Value) -> i64 {
    value
        .as_i64()
        .unwrap_or_else(|| panic!("no integer: {value}"))
}

fn position(client: &mut Client) -> Value {
    ok(client.request(json!({"type": "position"})))["position_nm"].take()
}

fn move_to(position_nm: i64) -> Value {
    json!({"type": "move_to", "position_nm": position_nm})
}

/// The samples of a photo reply's PNG, checked to be linear 16-bit RGB.
fn samples(reply: &Value) -> Vec<u16> {
    let png = BASE64_STANDARD
        .decode(reply["png"].as_str().expect("a photo"))
        .expect("base64");
    let mut reader = png::Decoder::new(std::io::Cursor::new(png))
        .read_info()
        .expect("a PNG");
    let info = reader.info();
    assert_eq!(info.color_type, png::ColorType::Rgb);
    assert_eq!(info.bit_depth, png::BitDepth::Sixteen);
    assert_eq!(info.gamma(), Some(png::ScaledFloat::new(1.0)));
    let mut bytes = vec![0; reader.output_buffer_size().expect("a size")];
    reader.next_frame(&mut bytes).expect("the pixels");
    bytes
        .chunks_exact(2)
        .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
        .collect()
}

#[test]
fn a_client_runs_a_short_stack() {
    let scene = scene_dir(&tmp_dir("serve_stack"));
    let served = serve(&[
        "--scene",
        text(&scene),
        "--rail",
        "fine-lead-screw",
        "--f-number",
        "5.6",
    ]);
    let mut client = served.connect();

    let homed = ok(client.request(json!({"type": "home", "id": 1})));
    assert_eq!(homed["id"], 1);
    assert_eq!(homed["position_nm"], 0);
    // The middle of the rail's travel.
    let subject_at = 20 * MM;
    let start = ok(client.request(json!({"type": "position"})));
    assert_eq!(start["subject_at_nm"], subject_at);
    assert_eq!(start["carriage_nm"], 0);
    let camera = ok(client.request(json!({"type": "camera"})));
    assert_eq!(camera["ready"], true);
    assert_eq!(camera["reason"], Value::Null);
    assert_eq!(camera["ready_at_s"], Value::Null);
    assert_eq!(camera["asleep"], false);
    assert_eq!(camera["buffered"], 0);
    assert_eq!(camera["shots"], 0);
    assert_eq!(camera["card_free"], 3_000);
    assert!((number(&camera["battery_percent"]) - 100.0).abs() < 0.1);

    let moved = ok(client.request(move_to(subject_at - MM / 2)));
    assert_eq!(moved["position_nm"], subject_at - MM / 2);
    let at = ok(client.request(json!({"type": "position"})));
    let fired = ok(client.request(json!({"type": "fire"})));
    assert_eq!(fired["shot"], 1);
    assert_eq!(
        integer(&fired["offset_nm"]),
        integer(&at["carriage_nm"]) - subject_at
    );
    assert_eq!(fired["f_number"], 5.6);
    assert!(number(&fired["shake_nm"]) > 0.0, "{fired}");
    let camera = ok(client.request(json!({"type": "camera"})));
    assert_eq!(camera["card_free"], 2_999);
    assert_eq!(camera["shots"], 1);

    ok(client.request(move_to(subject_at)));
    ok(client.request(move_to(subject_at + MM / 2)));
    assert_eq!(ok(client.request(json!({"type": "fire"})))["shot"], 2);
    let camera = ok(client.request(json!({"type": "camera"})));
    assert_eq!(camera["card_free"], 2_998);

    let photo = ok(client.request(json!({"type": "photo", "shot": 1})));
    assert_eq!(photo["shot"], 1);
    let lens = CameraProfile::shipped("mirrorless-electronic-shutter")
        .expect("shipped")
        .lens;
    let rail = RailProfile::shipped("fine-lead-screw").expect("shipped");
    let expected = Scene::load(&scene)
        .expect("the scene")
        .photo(
            &lens,
            &Shot {
                offset_nm: integer(&fired["offset_nm"]),
                f_number: 5.6,
                shake_nm: number(&fired["shake_nm"]),
                shake_direction_rad: rail.shake_direction_rad,
            },
        )
        .expect("a photo");
    let expected: Vec<u16> = expected
        .rgb
        .iter()
        .map(|v| (v.clamp(0.0, 1.0) * 65535.0).round() as u16)
        .collect();
    assert_eq!(samples(&photo), expected);
    let other = ok(client.request(json!({"type": "photo", "shot": 2})));
    assert_ne!(samples(&other), expected);
}

#[test]
fn stop_reaches_a_running_move() {
    const TARGET: i64 = 20 * MM;
    let served = serve(&["--rail", "long-travel"]);
    let mut client = served.connect();
    // The two replies, the move's first.
    let replies = |client: &mut Client| {
        let mut replies = [client.receive(), client.receive()];
        replies.sort_by_key(|reply| integer(&reply["id"]));
        replies
    };

    // Sent together: the stop is read before the move has started.
    client.send(format!(
        "{}\n{}\n",
        json!({"type": "move_to", "position_nm": TARGET, "id": 1}),
        json!({"type": "stop", "id": 2}),
    ));
    let [moved, stopped] = replies(&mut client);
    ok(stopped);
    let at = integer(&refused(moved, "stopped")["position_nm"]);
    assert!(at < TARGET, "stopped at {at}");

    client.send(format!(
        "{}\n",
        json!({"type": "move_to", "position_nm": TARGET, "id": 3})
    ));
    while integer(&position(&mut client)) < 4 * MM {
        thread::sleep(Duration::from_millis(1));
    }
    client.send(format!("{}\n", json!({"type": "stop", "id": 4})));
    let [moved, stopped] = replies(&mut client);
    ok(stopped);
    let at = integer(&refused(moved, "stopped")["position_nm"]);
    assert!(4 * MM < at && at < TARGET, "stopped at {at}");
    assert_eq!(position(&mut client), at);
}

#[test]
fn every_model_refusal_is_a_typed_reply() {
    let dir = tmp_dir("serve_refusals");
    let rail = dir.join("short.toml");
    fs::write(
        &rail,
        "description = \"A rail of 2 mm.\"
         shake_direction_rad = 0.0
         [rail]
         step_nm = 2_500
         top_speed_nm_per_s = 5_000_000.0
         acceleration_nm_per_s2 = 20_000_000.0
         backlash_nm = 0
         low_stop_nm = 0
         high_stop_nm = 2_000_000
         settle_amplitude_nm = 0.0
         settle_time_constant_s = 0.2",
    )
    .expect("write the rail");
    let camera = dir.join("slow.toml");
    fs::write(
        &camera,
        "description = \"A camera whose shutter lags by half a minute.\"
         [camera]
         shutter_lag_s = 30.0
         exposure_s = 1.0
         buffer_shots = 8
         write_s = 0.1
         card_shots = 100
         battery_capacity = 1000.0
         drain_per_shot = 1.0
         drain_per_s_awake = 0.0
         drain_per_s_asleep = 0.0
         sleep_after_s = 600.0
         wake_s = 1.0
         [lens]
         min_f_number = 2.8
         max_f_number = 22.0",
    )
    .expect("write the camera");
    let fire = json!({"type": "fire"});

    let served = serve(&["--rail", text(&rail), "--camera", text(&camera)]);
    let mut client = served.connect();
    let stopped = refused(client.request(move_to(3 * MM)), "end_stop");
    assert_eq!(stopped["side"], "high");
    assert_eq!(stopped["position_nm"], 2 * MM);
    let stopped = refused(client.request(move_to(-MM)), "end_stop");
    assert_eq!(stopped["side"], "low");
    assert_eq!(position(&mut client), 0);

    let fired = ok(client.request(fire.clone()));
    let waiting = refused(client.request(fire.clone()), "not_ready");
    assert_eq!(waiting["reason"], "exposing");
    let ready_at = number(&waiting["ready_at_s"]);
    assert!(ready_at > number(&fired["now_s"]), "{waiting}");
    assert!(ready_at > number(&waiting["now_s"]), "{waiting}");
    let state = ok(client.request(json!({"type": "camera"})));
    assert_eq!(state["ready"], false);
    assert_eq!(state["reason"], "exposing");
    assert_eq!(state["ready_at_s"], waiting["ready_at_s"]);
    assert_eq!(state["buffered"], 1);

    let served = serve(&["--not-homed"]);
    let mut client = served.connect();
    let lost = refused(client.request(move_to(MM)), "not_homed");
    assert_eq!(lost["position_nm"], Value::Null);
    assert_eq!(position(&mut client), Value::Null);
    ok(client.request(json!({"type": "home"})));
    ok(client.request(move_to(MM)));

    for (flags, code) in [
        (["--card-free", "0"], "card_full"),
        (["--battery-percent", "0"], "battery_empty"),
    ] {
        let served = serve(&flags);
        let mut client = served.connect();
        refused(client.request(fire.clone()), code);
        ok(client.request(json!({"type": "position"})));
    }

    // The rail starts 90 mm short of the subject, outside the scene's travel.
    let served = serve(&["--subject-at", "90"]);
    let mut client = served.connect();
    ok(client.request(fire));
    refused(
        client.request(json!({"type": "photo", "shot": 1})),
        "no_photo",
    );
}

#[test]
fn reset_returns_to_the_start_configuration() {
    let fire = json!({"type": "fire"});
    let reset = json!({"type": "reset"});
    let camera = json!({"type": "camera"});

    let served = serve(&["--battery-percent", "50", "--card-free", "3"]);
    let mut client = served.connect();
    ok(client.request(move_to(MM)));
    ok(client.request(fire.clone()));
    let state = ok(client.request(camera.clone()));
    assert_eq!(
        (&state["card_free"], &state["shots"]),
        (&json!(2), &json!(1))
    );
    ok(client.request(reset.clone()));
    assert_eq!(position(&mut client), 0);
    let state = ok(client.request(camera));
    assert_eq!(
        (&state["card_free"], &state["shots"]),
        (&json!(3), &json!(0))
    );
    assert_eq!(state["buffered"], 0);
    assert!((number(&state["battery_percent"]) - 50.0).abs() < 0.1);
    refused(
        client.request(json!({"type": "photo", "shot": 1})),
        "unknown_shot",
    );

    let served = serve(&["--not-homed"]);
    let mut client = served.connect();
    ok(client.request(json!({"type": "home"})));
    ok(client.request(reset.clone()));
    assert_eq!(position(&mut client), Value::Null);

    let served = serve(&["--card-free", "0"]);
    let mut client = served.connect();
    refused(client.request(fire.clone()), "card_full");
    ok(client.request(reset));
    refused(client.request(fire), "card_full");

    let served = serve(&["--rail", "long-travel"]);
    let mut client = served.connect();
    client.send(format!(
        "{}\n{}\n",
        json!({"type": "move_to", "position_nm": 5 * MM, "id": 1}),
        json!({"type": "reset", "id": 2}),
    ));
    // The reset is answered while the move still runs.
    let early = client.receive();
    assert_eq!(early["id"], 2);
    refused(early, "moving");
    let moved = ok(client.receive());
    assert_eq!(moved["position_nm"], 5 * MM);
}

#[test]
fn a_second_connection_is_busy() {
    let served = serve(&[]);
    let mut first = served.connect();
    let mut second = Client::open(served.address);
    let reply = refused(second.receive(), "busy");
    assert_eq!(reply["id"], Value::Null);
    assert_eq!(second.line(), None);
    assert_eq!(position(&mut first), 0);
    drop(first);
    assert_eq!(position(&mut served.connect()), 0);
}

#[test]
fn malformed_requests_get_typed_replies() {
    let served = serve(&[]);
    let mut client = served.connect();
    let cases: [(&[u8], &str, Option<&str>); 11] = [
        (b"home", "bad_request", None),
        (b"[1]", "bad_request", None),
        (b"", "bad_request", None),
        (b"{\"type\": \"\xff\"}", "bad_request", None),
        (br#"{"type": "dance"}"#, "unknown_request", None),
        (br#"{"id": 4}"#, "bad_field", Some("type")),
        (br#"{"type": "move_to"}"#, "bad_field", Some("position_nm")),
        (
            br#"{"type": "move_to", "position_nm": "far"}"#,
            "bad_field",
            Some("position_nm"),
        ),
        (
            br#"{"type": "move_to", "position_nm": 1e30}"#,
            "bad_field",
            Some("position_nm"),
        ),
        (
            br#"{"type": "photo", "shot": -1}"#,
            "bad_field",
            Some("shot"),
        ),
        (br#"{"type": "photo", "shot": 7}"#, "unknown_shot", None),
    ];
    for (line, code, field) in cases {
        client.send(line);
        client.send("\n");
        let reply = refused(client.receive(), code);
        if let Some(field) = field {
            assert_eq!(reply["field"], field, "{reply}");
            let detail = reply["detail"].as_str().expect("a detail");
            assert!(detail.contains(field), "{reply}");
        }
        assert_eq!(position(&mut client), 0);
    }
    let reply = ok(client.request(json!({"type": "position"})));
    assert_eq!(reply.get("id"), Some(&Value::Null));
    let reply = refused(
        client.request(json!({"type": "dance", "id": "a"})),
        "unknown_request",
    );
    assert_eq!(reply["id"], "a");

    // A request padded to `bytes`, not counting the newline.
    let padded = |bytes: usize| {
        let empty = json!({"type": "position", "pad": ""}).to_string().len();
        json!({"type": "position", "pad": "a".repeat(bytes - empty)})
    };
    ok(client.request(padded(65_536)));
    for bytes in [65_537, 1_000_000] {
        let reply = refused(client.request(padded(bytes)), "bad_request");
        assert_eq!(reply["id"], Value::Null);
        assert_eq!(position(&mut client), 0);
    }
}

#[test]
fn a_dropped_client_stops_the_move() {
    const TARGET: i64 = 20 * MM;
    let served = serve(&["--rail", "long-travel"]);
    let mut client = served.connect();
    client.send(format!("{}\n", move_to(TARGET)));
    while integer(&position(&mut client)) == 0 {
        thread::sleep(Duration::from_millis(1));
    }
    drop(client);
    let mut next = served.connect();
    let at = integer(&position(&mut next));
    assert!(at < TARGET, "the move ran on to {at}");
    thread::sleep(Duration::from_millis(100));
    assert_eq!(position(&mut next), at);
}

#[test]
fn a_taken_port_is_named() {
    let holder = TcpListener::bind("127.0.0.1:0").expect("a free port");
    let port = holder.local_addr().expect("an address").port().to_string();
    let output = run(&["serve", "--port", &port]);
    let message = stderr(&output);
    assert_eq!(output.status.code(), Some(1), "{message}");
    assert!(message.contains(&format!("127.0.0.1:{port}")), "{message}");
}

#[test]
fn bad_start_flags_are_refused() {
    let out = tmp_dir("serve_bad_flags").join("out");
    for [flag, value] in [
        ["--rail", "no-such-rail"],
        ["--scene", "no-such-scene"],
        ["--battery-percent", "101"],
    ] {
        let served = run(&["serve", "--port", "0", flag, value]);
        let stack = run(&[
            flag,
            value,
            "--start",
            "0",
            "--end",
            "0",
            "--step",
            "0.1",
            "--out",
            text(&out),
        ]);
        let first = |message: String| message.lines().next().map(str::to_owned);
        assert_eq!(served.status.code(), Some(2), "{flag}");
        assert_eq!(stack.status.code(), Some(2), "{flag}");
        assert!(served.stdout.is_empty(), "{flag}: it listened");
        let message = first(stderr(&served));
        assert_eq!(message, first(stderr(&stack)), "{flag}");
        assert!(message.is_some_and(|m| m.contains(flag)), "{flag}");
    }
}

#[test]
fn listens_on_loopback_and_prints_the_address() {
    let served = serve(&["--subject-at", "-1"]);
    assert!(served.address.ip().is_loopback());
    assert_ne!(served.address.port(), 0);
    for part in [
        "cicindela_campestris_front",
        "standard-stepper",
        "mirrorless-electronic-shutter",
        "subject at -1000000 nm",
    ] {
        assert!(served.start_line.contains(part), "{}", served.start_line);
    }
    served.connect();

    let output = run(&["serve", "--help"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let help = String::from_utf8(output.stdout).expect("UTF-8 help");
    for part in [
        "[default: 7878]",
        "1  cannot listen on the port",
        "2  bad input, refused before listening",
        "--not-homed",
        "long-travel",
    ] {
        assert!(help.contains(part), "serve --help lacks {part}: {help}");
    }
    assert!(!help.contains("--misfire"), "{help}");
}

#[test]
fn each_request_prints_one_line() {
    let mut served = serve(&["--card-free", "0"]);
    let mut client = served.connect();
    for request in [
        "{\"type\": \"home\"}",
        "{\"type\": \"fire\"}",
        "{\"type\": \"dance\\n\"}",
        "nonsense",
        "{\"type\": \"photo\"}",
        "{\"type\": \"position\"}",
    ] {
        client.send(format!("{request}\n"));
        client.receive();
    }
    served.kill();
    let mut printed = String::new();
    served
        .stdout
        .read_to_string(&mut printed)
        .expect("the output");
    assert_eq!(
        printed.lines().collect::<Vec<_>>(),
        [
            "home ok",
            "fire card_full",
            "dance\\n unknown_request",
            "- bad_request",
            "photo bad_field",
            "position ok",
        ]
    );
}
