// SPDX-License-Identifier: GPL-3.0-only
//! The interface on a loopback port: one JSON object per line, described in
//! `docs/interface.md`.

use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, Scope};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use focusrailphantom::camera::{FireError, Refusal as CameraRefusal, Wait};
use focusrailphantom::rail::{RailError, Side};
use serde_json::{Map, Value, json};

use crate::run::Device;
use crate::session::{Event, Fault, Moved, Refusal, Session, Travel};

/// The version of the interface, named by the greeting.
const VERSION: u32 = 1;

/// The most bytes of a request line, not counting its newline.
const MAX_LINE: usize = 64 * 1024;

/// Every request type.
const REQUESTS: [&str; 23] = [
    "home",
    "move_to",
    "stop",
    "position",
    "fire",
    "photo",
    "camera",
    "reset",
    "state",
    "end_stop_low",
    "end_stop_high",
    "empty_battery",
    "fill_card",
    "power_off",
    "power_on",
    "set_refuse_move",
    "clear_refuse_move",
    "set_misfire",
    "clear_misfire",
    "set_no_answer",
    "clear_no_answer",
    "set_stuck_axis",
    "clear_stuck_axis",
];

/// Every event, under the name it has both as a request and as a typed word.
const EVENTS: [(&str, Event); 14] = [
    ("end_stop_low", Event::EndStop(Side::Low)),
    ("end_stop_high", Event::EndStop(Side::High)),
    ("empty_battery", Event::EmptyBattery),
    ("fill_card", Event::FillCard),
    ("power_off", Event::PowerOff),
    ("power_on", Event::PowerOn),
    ("set_refuse_move", Event::Set(Fault::RefuseMove)),
    ("clear_refuse_move", Event::Clear(Fault::RefuseMove)),
    ("set_misfire", Event::Set(Fault::Misfire)),
    ("clear_misfire", Event::Clear(Fault::Misfire)),
    ("set_no_answer", Event::Set(Fault::NoAnswer)),
    ("clear_no_answer", Event::Clear(Fault::NoAnswer)),
    ("set_stuck_axis", Event::Set(Fault::StuckAxis)),
    ("clear_stuck_axis", Event::Clear(Fault::StuckAxis)),
];

/// The words that can be typed, in one line.
pub(crate) fn event_words() -> String {
    EVENTS.map(|(name, _)| name).join(", ")
}

/// What the event called `name` asks for.
fn event(name: &str) -> Option<Request> {
    let &(_, event) = EVENTS.iter().find(|&&(n, _)| n == name)?;
    Some(match event {
        Event::EndStop(side) => Request::Move(Target::EndStop(side)),
        event => Request::Call(Call::Event(event)),
    })
}

/// Every error code.
const CODES: [&str; 17] = [
    "bad_request",
    "unknown_request",
    "bad_field",
    "busy",
    "powered_off",
    "not_homed",
    "moving",
    "stopped",
    "end_stop",
    "move_refused",
    "no_answer",
    "not_ready",
    "card_full",
    "battery_empty",
    "misfire",
    "unknown_shot",
    "no_photo",
];

fn code(refusal: &Refusal) -> &'static str {
    match refusal {
        Refusal::Rail(error) => match error {
            RailError::PoweredOff => "powered_off",
            RailError::NotHomed => "not_homed",
            RailError::Busy => "moving",
            RailError::Stopped => "stopped",
            RailError::EndStop(_) => "end_stop",
            RailError::MoveRefused => "move_refused",
            RailError::NoAnswer => "no_answer",
        },
        Refusal::Fire(error) => match error {
            FireError::NotReady { .. } => "not_ready",
            FireError::Refused(CameraRefusal::CardFull) => "card_full",
            FireError::Refused(CameraRefusal::BatteryEmpty) => "battery_empty",
            FireError::Misfire => "misfire",
            FireError::NoAnswer => "no_answer",
        },
        Refusal::UnknownShot(_) => "unknown_shot",
        Refusal::NoPhoto(_) => "no_photo",
    }
}

fn wait_name(wait: Wait) -> &'static str {
    match wait {
        Wait::Exposing => "exposing",
        Wait::FlashRecharging => "flash_recharging",
        Wait::BufferFull => "buffer_full",
        Wait::Asleep => "asleep",
    }
}

enum Request {
    Move(Target),
    Call(Call),
}

/// Where a move goes.
#[derive(Clone, Copy)]
enum Target {
    Home,
    Position(i64),
    EndStop(Side),
}

/// A request that waits for no move.
enum Call {
    Stop,
    Position,
    Fire,
    Photo(u64),
    Camera,
    Reset,
    State,
    /// An event that waits for no move.
    Event(Event),
}

/// A reply without its identifier.
struct Answer {
    /// The code and detail of an error.
    error: Option<(&'static str, String)>,
    /// An object with the reply's own fields.
    fields: Value,
}

impl Answer {
    fn ok(fields: Value) -> Self {
        Self {
            error: None,
            fields,
        }
    }

    fn error(code: &'static str, detail: impl Into<String>, fields: Value) -> Self {
        debug_assert!(CODES.contains(&code), "every code of a reply is listed");
        Self {
            error: Some((code, detail.into())),
            fields,
        }
    }

    /// `ok` or the error's code.
    fn outcome(&self) -> &'static str {
        self.error.as_ref().map_or("ok", |&(code, _)| code)
    }

    fn message(self, id: Value) -> Value {
        let mut message = self.fields;
        message["id"] = id;
        match self.error {
            None => message["type"] = "ok".into(),
            Some((code, detail)) => {
                message["type"] = "error".into();
                message["code"] = code.into();
                message["detail"] = detail.into();
            }
        }
        message
    }
}

/// A line a client sent.
struct Incoming {
    id: Value,
    /// The request type as the terminal shows it.
    name: String,
    request: Result<Request, Answer>,
}

fn parse(line: &[u8]) -> Incoming {
    let bad = |detail: String| Incoming {
        id: Value::Null,
        name: "-".to_owned(),
        request: Err(Answer::error("bad_request", detail, json!({}))),
    };
    let message = match serde_json::from_slice(line) {
        Ok(Value::Object(message)) => message,
        Ok(_) => return bad("a request is a JSON object".to_owned()),
        Err(e) => return bad(format!("not JSON: {e}")),
    };
    let id = message.get("id").cloned().unwrap_or_default();
    let kind = message.get("type").and_then(Value::as_str);
    Incoming {
        id,
        // Escaped: what a client sends stays on one line.
        name: kind.map_or_else(|| "-".to_owned(), |k| k.escape_default().to_string()),
        request: request(&message),
    }
}

fn request(message: &Map<String, Value>) -> Result<Request, Answer> {
    let name = |v: &Value| v.as_str().map(str::to_owned);
    let kind = field(message, "type", name, "a request type")?;
    let request = match kind.as_str() {
        "home" => Request::Move(Target::Home),
        "move_to" => {
            let expected = "a whole number of nanometres";
            let target = field(message, "position_nm", Value::as_i64, expected)?;
            Request::Move(Target::Position(target))
        }
        "stop" => Request::Call(Call::Stop),
        "position" => Request::Call(Call::Position),
        "fire" => Request::Call(Call::Fire),
        "photo" => {
            let shot = field(message, "shot", Value::as_u64, "a shot number")?;
            Request::Call(Call::Photo(shot))
        }
        "camera" => Request::Call(Call::Camera),
        "reset" => Request::Call(Call::Reset),
        "state" => Request::Call(Call::State),
        name => event(name).ok_or_else(|| {
            let detail = format!("no request is called {kind:?}");
            Answer::error("unknown_request", detail, json!({}))
        })?,
    };
    debug_assert!(REQUESTS.contains(&kind.as_str()), "every request is listed");
    Ok(request)
}

/// The field `name` as `read` takes it.
fn field<T>(
    message: &Map<String, Value>,
    name: &str,
    read: impl Fn(&Value) -> Option<T>,
    expected: &str,
) -> Result<T, Answer> {
    let bad = |detail| Answer::error("bad_field", detail, json!({ "field": name }));
    let value = message
        .get(name)
        .ok_or_else(|| bad(format!("the request lacks `{name}`")))?;
    read(value).ok_or_else(|| bad(format!("`{name}` needs {expected}, not {value}")))
}

fn side_name(side: Side) -> &'static str {
    match side {
        Side::Low => "low",
        Side::High => "high",
    }
}

/// The reply to a refusal, with `fields` and those the refusal brings.
fn refused(session: &Session, refusal: &Refusal, mut fields: Value) -> Answer {
    match refusal {
        Refusal::Rail(RailError::EndStop(side)) => fields["side"] = side_name(*side).into(),
        Refusal::Fire(FireError::NotReady { until, reason }) => {
            fields["reason"] = wait_name(*reason).into();
            fields["ready_at_s"] = until.as_secs_f64().into();
            fields["now_s"] = session.now().as_secs_f64().into();
        }
        _ => {}
    }
    Answer::error(code(refusal), refusal.to_string(), fields)
}

/// Runs the move the rail was claimed for.
fn travel(session: &Session, claim: Result<Travel<'_>, RailError>, target: Target) -> Answer {
    let moved = match claim {
        Ok(travel) => match target {
            Target::Home => travel.home(),
            Target::Position(position) => travel.move_to(position),
            Target::EndStop(side) => travel.drive_to(side),
        },
        Err(error) => Moved {
            outcome: Err(error),
            position_nm: session.state().position.counted_nm,
        },
    };
    let mut fields = json!({ "position_nm": moved.position_nm });
    match (target, moved.outcome) {
        // The stop that was asked for is what a drive into it is for.
        (Target::EndStop(side), Err(RailError::EndStop(reached))) if reached == side => {
            fields["side"] = side_name(side).into();
            Answer::ok(fields)
        }
        (_, Ok(())) => Answer::ok(fields),
        (_, Err(error)) => refused(session, &Refusal::Rail(error), fields),
    }
}

fn call(session: &Session, call: Call) -> Answer {
    let answer = |outcome: Result<Value, Refusal>| {
        outcome.map_or_else(|e| refused(session, &e, json!({})), Answer::ok)
    };
    match call {
        Call::Stop => answer(session.stop().map(|()| json!({})).map_err(Refusal::Rail)),
        Call::Reset => answer(session.reset().map(|()| json!({})).map_err(Refusal::Rail)),
        Call::Position => answer(session.position().map(|position| {
            json!({
                "position_nm": position.counted_nm,
                "carriage_nm": position.carriage_nm,
                "subject_at_nm": session.device().subject_at_nm,
            })
        })),
        Call::Fire => answer(
            session
                .fire()
                .map(|fired| {
                    json!({
                        "shot": fired.number,
                        "offset_nm": fired.shot.offset_nm,
                        "f_number": fired.shot.f_number,
                        "shake_nm": fired.shot.shake_nm,
                        "now_s": fired.now.as_secs_f64(),
                    })
                })
                .map_err(Refusal::Fire),
        ),
        Call::Photo(shot) => answer(
            session
                .photo(shot)
                .map(|png| json!({ "shot": shot, "png": BASE64_STANDARD.encode(png) })),
        ),
        Call::Camera => answer(session.camera().map(|camera| {
            let status = camera.status;
            json!({
                "ready": status.ready.is_none(),
                "reason": status.ready.map(|(_, wait)| wait_name(wait)),
                "ready_at_s": status.ready.map(|(until, _)| until.as_secs_f64()),
                "now_s": camera.now.as_secs_f64(),
                "asleep": status.asleep,
                "battery_percent": camera.battery_percent,
                "card_free": status.card_free,
                "buffered": status.buffered,
                "shots": camera.shots,
            })
        })),
        Call::State => {
            let state = session.state();
            let faults: Vec<&str> = EVENTS
                .iter()
                .filter_map(|&(name, event)| match event {
                    Event::Set(fault) if state.faults.contains(&fault) => name.strip_prefix("set_"),
                    _ => None,
                })
                .collect();
            Answer::ok(json!({
                "powered": state.powered,
                "position_nm": state.position.counted_nm,
                "carriage_nm": state.position.carriage_nm,
                "end_stop": state.end_stop.map(side_name),
                "battery_empty": state.battery_empty,
                "card_full": state.card_full,
                "faults": faults,
            }))
        }
        Call::Event(event) => answer(session.apply(event).map(|()| json!({}))),
    }
}

/// Writes one message as one line. A client that is gone reads nothing more, so
/// a failed write is left to the reading side to notice.
fn send(writer: &Mutex<TcpStream>, message: &Value) {
    let line = format!("{message}\n");
    let mut writer = writer.lock().expect("no holder of the writer panics");
    let _ = writer.write_all(line.as_bytes());
}

/// Prints one line on the terminal.
fn print(line: fmt::Arguments<'_>) {
    // A closed terminal is no reason to stop serving.
    let _ = writeln!(io::stdout(), "{line}");
}

/// Prints the request's line, then replies.
fn reply(writer: &Mutex<TcpStream>, name: &str, id: Value, answer: Answer) {
    print(format_args!("{name} {}", answer.outcome()));
    send(writer, &answer.message(id));
}

/// Runs `request` on a thread of its own and hands its answer to `done`.
fn start<'scope>(
    scope: &'scope Scope<'scope, '_>,
    session: &'scope Session,
    request: Request,
    done: impl FnOnce(Answer) + Send + 'scope,
) {
    match request {
        Request::Move(target) => {
            // Claimed before the next line is read, so that a stop or a reset
            // in it finds the move.
            let claim = session.claim_rail();
            scope.spawn(move || done(travel(session, claim, target)));
        }
        Request::Call(request) => {
            scope.spawn(move || done(call(session, request)));
        }
    }
}

/// Sets off the events typed on the standard input, one word per line, until
/// the input ends.
fn typed<'scope>(scope: &'scope Scope<'scope, '_>, session: &'scope Session) {
    for line in io::stdin().lock().split(b'\n') {
        let Ok(line) = line else { break };
        let line = String::from_utf8_lossy(&line);
        let word = line.trim();
        if word.is_empty() {
            continue;
        }
        match event(word) {
            Some(request) => {
                let word = word.to_owned();
                start(scope, session, request, move |answer| {
                    print(format_args!("{word} {}", answer.outcome()));
                });
            }
            None => print(format_args!(
                "no event is called {}; the words are {}",
                word.escape_default(),
                event_words()
            )),
        }
    }
}

/// Serves one client until it disconnects. Every request runs on its own
/// thread, so that a stop reaches a running move.
fn converse(session: &Session, stream: TcpStream) -> io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let writer = &Mutex::new(stream);
    send(writer, &json!({ "type": "hello", "interface": VERSION }));
    thread::scope(|scope| {
        let mut line = Vec::new();
        loop {
            line.clear();
            // One byte more than the longest line, for its newline.
            let mut bounded = (&mut reader).take(MAX_LINE as u64 + 1);
            if matches!(bounded.read_until(b'\n', &mut line), Ok(0) | Err(_)) {
                break;
            }
            if line.len() > MAX_LINE && !line.ends_with(b"\n") {
                if reader.skip_until(b'\n').is_err() {
                    break;
                }
                let detail = format!("a request line holds at most {MAX_LINE} bytes");
                let answer = Answer::error("bad_request", detail, json!({}));
                reply(writer, "-", Value::Null, answer);
                continue;
            }
            let Incoming { id, name, request } = parse(&line);
            match request {
                Ok(request) => start(scope, session, request, move |answer| {
                    reply(writer, &name, id, answer);
                }),
                Err(answer) => reply(writer, &name, id, answer),
            }
        }
        // The client is gone, and nobody else would stop its move.
        if let Err(e) = session.stop() {
            eprintln!("the move goes on: {e}");
        }
    });
    Ok(())
}

/// Serves `device` on the loopback `port` until the program is stopped;
/// `names` are the scene and profiles for the start line.
pub(crate) fn serve(device: Device, names: &str, port: u16) -> Result<(), String> {
    let (f_number, subject_at) = (device.f_number, device.subject_at_nm);
    let session = Session::new(device).map_err(|e| e.to_string())?;
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let cannot = |e: io::Error| format!("cannot listen on {address}: {e}");
    let listener = TcpListener::bind(address).map_err(cannot)?;
    let bound = listener.local_addr().map_err(cannot)?;
    writeln!(
        io::stdout(),
        "listening on {bound} ({names}, f/{f_number}, subject at {subject_at} nm)"
    )
    .map_err(|e| format!("cannot print the address: {e}"))?;

    let taken = &AtomicBool::new(false);
    let session = &session;
    thread::scope(|scope| {
        scope.spawn(move || typed(scope, session));
        for stream in listener.incoming() {
            let stream = match stream {
                Ok(stream) => stream,
                Err(e) => {
                    eprintln!("a connection failed: {e}");
                    continue;
                }
            };
            if taken.swap(true, Ordering::SeqCst) {
                let busy = Answer::error("busy", "another client is connected", json!({}));
                send(&Mutex::new(stream), &busy.message(Value::Null));
                continue;
            }
            scope.spawn(move || {
                if let Err(e) = converse(session, stream) {
                    eprintln!("a connection failed: {e}");
                }
                taken.store(false, Ordering::SeqCst);
            });
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::Duration;

    use super::*;

    #[test]
    fn reference_page_matches_the_codes() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/interface.md");
        let page = fs::read_to_string(path).expect("the reference page");
        // The names in the first column of the table under `heading`.
        let names = |heading: &str| {
            let (_, section) = page.split_once(heading).expect(heading);
            let section = section.split("\n## ").next().expect("a section");
            let mut names: Vec<&str> = section
                .lines()
                .filter_map(|line| line.strip_prefix("| `")?.split('`').next())
                .collect();
            names.sort_unstable();
            names
        };
        let sorted = |mut list: Vec<&'static str>| {
            list.sort_unstable();
            list
        };
        assert_eq!(names("\n## Requests\n"), sorted(REQUESTS.to_vec()));
        assert_eq!(names("\n## Codes\n"), sorted(CODES.to_vec()));
        let events = EVENTS.map(|(name, _)| name);
        assert_eq!(names("\n## Events\n"), sorted(events.to_vec()));
        for name in events {
            assert!(REQUESTS.contains(&name), "{name}");
        }

        // What the program can answer is what the lists name.
        for name in REQUESTS {
            let line = json!({ "type": name, "position_nm": 0, "shot": 1 }).to_string();
            assert!(parse(line.as_bytes()).request.is_ok(), "{name}");
        }
        let rail = [
            RailError::PoweredOff,
            RailError::NotHomed,
            RailError::Busy,
            RailError::Stopped,
            RailError::EndStop(Side::Low),
            RailError::MoveRefused,
            RailError::NoAnswer,
        ];
        let not_ready = FireError::NotReady {
            until: Duration::ZERO,
            reason: Wait::Exposing,
        };
        let fire = [
            not_ready,
            FireError::Refused(CameraRefusal::CardFull),
            FireError::Refused(CameraRefusal::BatteryEmpty),
            FireError::Misfire,
            FireError::NoAnswer,
        ];
        let refusals = rail
            .map(Refusal::Rail)
            .into_iter()
            .chain(fire.map(Refusal::Fire))
            .chain([Refusal::UnknownShot(1), Refusal::NoPhoto(String::new())]);
        for refusal in refusals {
            assert!(CODES.contains(&code(&refusal)), "{refusal:?}");
        }
    }
}
