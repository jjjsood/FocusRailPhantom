// SPDX-License-Identifier: GPL-3.0-only

mod common;

use std::thread;
use std::time::Duration;

use common::{Client, Served, integer, move_to, number, ok, position, refused, serve};
use serde_json::{Value, json};

const MM: i64 = 1_000_000;

const FAULTS: [&str; 4] = ["refuse_move", "misfire", "no_answer", "stuck_axis"];

fn request(client: &mut Client, kind: &str) -> Value {
    client.request(json!({ "type": kind }))
}

fn state(client: &mut Client) -> Value {
    ok(request(client, "state"))
}

/// Sends `request`, and checks the line the program prints for it.
#[track_caller]
fn ask(served: &mut Served, client: &mut Client, request: Value) -> Value {
    let kind = request["type"].as_str().expect("a type").to_owned();
    let reply = client.request(request);
    let outcome = reply["code"].as_str().unwrap_or("ok");
    assert_eq!(served.printed(), format!("{kind} {outcome}"));
    reply
}

/// The reply to a fire once the camera has nothing left to wait for.
fn fire(client: &mut Client) -> Value {
    loop {
        let reply = request(client, "fire");
        if reply["code"] != "not_ready" {
            return reply;
        }
        let wait = number(&reply["ready_at_s"]) - number(&reply["now_s"]);
        thread::sleep(Duration::from_secs_f64(wait.max(0.0)));
    }
}

/// Checks a rail standing at the `side` end stop with its carriage at `at`: a
/// move further out is refused, and one inwards leaves the stop.
#[track_caller]
fn at_end_stop(client: &mut Client, side: &str, at: i64, beyond: i64, inside: i64) {
    let here = state(client);
    assert_eq!(here["end_stop"], side, "{here}");
    assert_eq!(here["carriage_nm"], at, "{here}");
    let refusal = refused(client.request(move_to(beyond)), "end_stop");
    assert_eq!(refusal["side"], side);
    assert_eq!(state(client)["carriage_nm"], at);
    ok(client.request(move_to(inside)));
    assert_eq!(state(client)["end_stop"], Value::Null);
}

#[test]
fn end_stop() {
    let served = serve(&["--rail", "long-travel"]);
    let mut client = served.connect();
    let unhomed = serve(&["--rail", "long-travel", "--not-homed"]);
    let mut other = unhomed.connect();

    // From the stop itself, homed and unhomed.
    for (client, position) in [(&mut client, json!(0)), (&mut other, Value::Null)] {
        let reply = ok(request(client, "end_stop_low"));
        assert_eq!(reply["side"], "low", "{reply}");
        assert_eq!(reply["position_nm"], position, "{reply}");
    }
    ok(client.request(move_to(2 * MM)));
    let reply = ok(request(&mut client, "end_stop_low"));
    assert_eq!(reply["side"], "low", "{reply}");
    assert_eq!(reply["position_nm"], 0, "{reply}");
    at_end_stop(&mut client, "low", 0, -5 * MM, 2 * MM);

    // Sent together: the move is claimed before the event is read.
    client.send(format!(
        "{}\n{}\n",
        json!({"type": "move_to", "position_nm": 20 * MM, "id": 1}),
        json!({"type": "end_stop_high", "id": 2}),
    ));
    assert_eq!(refused(client.receive(), "moving")["id"], 2);
    client.send(format!("{}\n", json!({"type": "stop", "id": 3})));
    let mut replies = [client.receive(), client.receive()];
    replies.sort_by_key(|reply| integer(&reply["id"]));
    let [moved, stopped] = replies;
    refused(moved, "stopped");
    ok(stopped);

    // The whole travel, for both programs at once.
    let drive = format!("{}\n", json!({"type": "end_stop_high"}));
    client.send(&drive);
    other.send(&drive);
    // The counted position lies past the stop by the backlash.
    for (client, position) in [
        (&mut client, json!(250 * MM + 60_000)),
        (&mut other, Value::Null),
    ] {
        let reply = ok(client.receive());
        assert_eq!(reply["side"], "high", "{reply}");
        assert_eq!(reply["position_nm"], position, "{reply}");
    }
    let again = ok(request(&mut client, "end_stop_high"));
    assert_eq!(again["side"], "high", "{again}");
    at_end_stop(&mut client, "high", 250 * MM, 260 * MM, 249 * MM);

    let here = state(&mut other);
    assert_eq!(here["end_stop"], "high", "{here}");
    assert_eq!(here["carriage_nm"], 250 * MM, "{here}");
    refused(other.request(move_to(260 * MM)), "not_homed");
}

#[test]
fn camera_events() {
    let served = serve(&[
        "--camera",
        "entry-body-small-buffer",
        "--battery-percent",
        "50",
        "--card-free",
        "3",
    ]);
    let mut client = served.connect();

    // A shot takes this camera most of a second to write.
    assert_eq!(ok(fire(&mut client))["shot"], 1);
    ok(request(&mut client, "fill_card"));
    for _ in 0..2 {
        refused(request(&mut client, "fire"), "card_full");
    }
    let camera = ok(request(&mut client, "camera"));
    assert_eq!(camera["card_free"], 0, "{camera}");
    assert_eq!(camera["buffered"], 1, "{camera}");
    ok(client.request(move_to(MM)));

    ok(request(&mut client, "reset"));
    assert_eq!(ok(request(&mut client, "camera"))["card_free"], 3);

    ok(request(&mut client, "empty_battery"));
    for _ in 0..2 {
        refused(request(&mut client, "fire"), "battery_empty");
    }
    ok(client.request(move_to(MM)));

    ok(request(&mut client, "reset"));
    let camera = ok(request(&mut client, "camera"));
    assert!(
        (number(&camera["battery_percent"]) - 50.0).abs() < 0.1,
        "{camera}"
    );
    ok(fire(&mut client));
}

#[test]
fn power_cycle() {
    let served = serve(&[]);
    let mut client = served.connect();
    ok(client.request(move_to(MM)));
    let carriage = ok(request(&mut client, "position"))["carriage_nm"].take();

    ok(request(&mut client, "power_off"));
    for command in [
        move_to(0),
        json!({"type": "home"}),
        json!({"type": "position"}),
    ] {
        refused(client.request(command), "powered_off");
    }
    ok(fire(&mut client));
    refused(request(&mut client, "power_off"), "powered_off");

    ok(request(&mut client, "power_on"));
    ok(request(&mut client, "power_on"));
    let here = ok(request(&mut client, "position"));
    assert_eq!(here.get("position_nm"), Some(&Value::Null), "{here}");
    assert_eq!(here["carriage_nm"], carriage, "{here}");
    refused(client.request(move_to(0)), "not_homed");
    ok(request(&mut client, "home"));
    ok(client.request(move_to(MM)));
}

#[test]
fn power_off_during_a_move() {
    const TARGET: i64 = 20 * MM;
    let served = serve(&["--rail", "long-travel"]);
    let mut client = served.connect();
    client.send(format!(
        "{}\n",
        json!({"type": "move_to", "position_nm": TARGET, "id": 1})
    ));
    // Past the ramp of 2.8 mm, so the rail cruises.
    while integer(&state(&mut client)["carriage_nm"]) < 4 * MM {
        thread::sleep(Duration::from_millis(1));
    }
    client.send(format!("{}\n", json!({"type": "power_off", "id": 2})));
    let mut replies = [client.receive(), client.receive()];
    replies.sort_by_key(|reply| integer(&reply["id"]));
    let [moved, cut] = replies;
    ok(cut);
    let moved = refused(moved, "powered_off");
    assert_eq!(moved.get("position_nm"), Some(&Value::Null), "{moved}");

    let first = state(&mut client);
    let at = integer(&first["carriage_nm"]);
    assert!((4 * MM..TARGET).contains(&at), "cut at {at}");
    assert_eq!(first["powered"], false, "{first}");
    assert_eq!(first.get("position_nm"), Some(&Value::Null), "{first}");
    assert_eq!(state(&mut client), first);
}

#[test]
fn faults() {
    let served = serve(&[]);
    let mut client = served.connect();

    ok(request(&mut client, "set_refuse_move"));
    refused(client.request(move_to(MM)), "move_refused");
    ok(client.request(move_to(MM)));

    ok(request(&mut client, "set_misfire"));
    refused(request(&mut client, "fire"), "misfire");
    assert_eq!(ok(fire(&mut client))["shot"], 1);

    ok(request(&mut client, "set_no_answer"));
    for kind in ["position", "fire", "camera"] {
        refused(request(&mut client, kind), "no_answer");
    }
    refused(client.request(move_to(2 * MM)), "no_answer");
    state(&mut client);
    ok(request(&mut client, "clear_no_answer"));
    ok(request(&mut client, "position"));
    ok(fire(&mut client));
    ok(request(&mut client, "camera"));
    ok(client.request(move_to(2 * MM)));

    ok(request(&mut client, "set_stuck_axis"));
    assert_eq!(ok(client.request(move_to(5 * MM)))["position_nm"], 2 * MM);
    assert_eq!(position(&mut client), 2 * MM);
    ok(request(&mut client, "clear_stuck_axis"));
    assert_eq!(ok(client.request(move_to(5 * MM)))["position_nm"], 5 * MM);

    // Cleared before it is met.
    for fault in ["refuse_move", "misfire"] {
        ok(request(&mut client, &format!("set_{fault}")));
        ok(request(&mut client, &format!("clear_{fault}")));
    }
    ok(client.request(move_to(MM)));
    ok(fire(&mut client));

    for fault in FAULTS {
        ok(request(&mut client, &format!("set_{fault}")));
    }
    ok(request(&mut client, "reset"));
    assert_eq!(ok(client.request(move_to(MM)))["position_nm"], MM);
    ok(request(&mut client, "position"));
    ok(fire(&mut client));
    ok(request(&mut client, "camera"));
}

/// Types `word` and checks the line printed for it.
#[track_caller]
fn word(served: &mut Served, word: &str, outcome: &str) {
    assert_eq!(served.type_word(word), format!("{word} {outcome}"));
}

#[test]
fn typed_words_match_requests() {
    let mut served = serve(&["--rail", "long-travel"]);
    let mut client = served.connect();
    let at = |served: &mut Served, client: &mut Client, target| {
        ok(ask(served, client, move_to(target)))["position_nm"].take()
    };
    let asked = |kind: &str| json!({ "type": kind });

    word(&mut served, "power_off", "ok");
    let reply = ask(&mut served, &mut client, asked("position"));
    refused(reply, "powered_off");
    word(&mut served, "power_off", "powered_off");
    word(&mut served, "power_on", "ok");
    let reply = ask(&mut served, &mut client, move_to(MM));
    refused(reply, "not_homed");
    ok(ask(&mut served, &mut client, asked("home")));

    for (event, code) in [
        ("empty_battery", "battery_empty"),
        ("fill_card", "card_full"),
        ("set_misfire", "misfire"),
    ] {
        word(&mut served, event, "ok");
        refused(ask(&mut served, &mut client, asked("fire")), code);
        ok(ask(&mut served, &mut client, asked("reset")));
    }
    word(&mut served, "set_misfire", "ok");
    word(&mut served, "clear_misfire", "ok");
    ok(ask(&mut served, &mut client, asked("fire")));

    word(&mut served, "set_refuse_move", "ok");
    refused(ask(&mut served, &mut client, move_to(MM)), "move_refused");
    word(&mut served, "set_refuse_move", "ok");
    word(&mut served, "clear_refuse_move", "ok");
    assert_eq!(at(&mut served, &mut client, MM), MM);

    word(&mut served, "set_no_answer", "ok");
    refused(ask(&mut served, &mut client, asked("camera")), "no_answer");
    word(&mut served, "clear_no_answer", "ok");
    ok(ask(&mut served, &mut client, asked("camera")));

    word(&mut served, "set_stuck_axis", "ok");
    assert_eq!(at(&mut served, &mut client, 2 * MM), MM);
    word(&mut served, "clear_stuck_axis", "ok");
    assert_eq!(at(&mut served, &mut client, 2 * MM), 2 * MM);

    word(&mut served, "end_stop_low", "ok");
    let here = ok(ask(&mut served, &mut client, asked("state")));
    assert_eq!(here["end_stop"], "low", "{here}");
    assert_eq!(here["carriage_nm"], 0, "{here}");

    // A blank line is skipped; an unknown word gets the list of words.
    let listed = served.type_word("  \nsmoke");
    assert!(listed.contains("smoke"), "{listed}");
    for event in [
        "end_stop_low",
        "end_stop_high",
        "empty_battery",
        "fill_card",
    ]
    .into_iter()
    .chain(["power_off", "power_on"])
    {
        assert!(listed.contains(event), "{listed}");
    }
    for fault in FAULTS {
        assert!(listed.contains(&format!("set_{fault}")), "{listed}");
        assert!(listed.contains(&format!("clear_{fault}")), "{listed}");
    }
    assert_eq!(ok(ask(&mut served, &mut client, asked("state"))), here);

    // Stopped on its way up, which spares the whole travel.
    served.type_line("end_stop_high");
    while integer(&state(&mut client)["carriage_nm"]) == 0 {
        thread::sleep(Duration::from_millis(1));
    }
    ok(request(&mut client, "stop"));
    let mut lines = Vec::new();
    while lines.len() < 2 {
        let line = served.printed();
        if line != "state ok" {
            lines.push(line);
        }
    }
    lines.sort();
    assert_eq!(lines, ["end_stop_high stopped", "stop ok"]);

    served.close_input();
    ok(ask(&mut served, &mut client, asked("position")));
}

#[test]
fn state_reply() {
    let mut served = serve(&[]);
    let mut client = served.connect();
    let mut send =
        |served: &mut Served, kind: &str| ask(served, &mut client, json!({ "type": kind }));
    let start = json!({
        "type": "ok", "id": null, "powered": true, "position_nm": 0, "carriage_nm": 0,
        "end_stop": "low", "battery_empty": false, "card_full": false, "faults": [],
    });
    assert_eq!(send(&mut served, "state"), start);

    ok(send(&mut served, "power_off"));
    let here = send(&mut served, "state");
    assert_eq!(here["powered"], false, "{here}");
    assert_eq!(here.get("position_nm"), Some(&Value::Null), "{here}");

    ok(send(&mut served, "empty_battery"));
    ok(send(&mut served, "fill_card"));
    for fault in FAULTS {
        ok(send(&mut served, &format!("set_{fault}")));
    }
    let here = send(&mut served, "state");
    assert_eq!(here["battery_empty"], true, "{here}");
    assert_eq!(here["card_full"], true, "{here}");
    assert_eq!(here["faults"], json!(FAULTS), "{here}");
    for (cleared, fault) in FAULTS.iter().enumerate() {
        ok(send(&mut served, &format!("clear_{fault}")));
        let left = &FAULTS[cleared + 1..];
        assert_eq!(send(&mut served, "state")["faults"], json!(left));
    }

    ok(send(&mut served, "power_on"));
    let here = send(&mut served, "state");
    assert_eq!(here["powered"], true, "{here}");
    assert_eq!(here.get("position_nm"), Some(&Value::Null), "{here}");
    ok(send(&mut served, "home"));
    assert_eq!(send(&mut served, "state")["position_nm"], 0);
    ok(send(&mut served, "reset"));
    assert_eq!(send(&mut served, "state"), start);

    // A one-shot fault is gone once it has fired.
    ok(send(&mut served, "set_refuse_move"));
    refused(send(&mut served, "home"), "move_refused");
    assert_eq!(send(&mut served, "state")["faults"], json!([]));
    ok(send(&mut served, "set_misfire"));
    refused(send(&mut served, "fire"), "misfire");
    assert_eq!(send(&mut served, "state")["faults"], json!([]));

    word(&mut served, "empty_battery", "ok");
    assert_eq!(send(&mut served, "state")["battery_empty"], true);

    ok(ask(&mut served, &mut client, move_to(MM)));
    let here = ok(ask(&mut served, &mut client, json!({"type": "state"})));
    assert_eq!(here["end_stop"], Value::Null, "{here}");
    ok(ask(
        &mut served,
        &mut client,
        json!({"type": "end_stop_low"}),
    ));
    let here = ok(ask(&mut served, &mut client, json!({"type": "state"})));
    assert_eq!(here["end_stop"], "low", "{here}");
}
