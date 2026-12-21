// SPDX-License-Identifier: GPL-3.0-only

mod common;

use std::env;
use std::fs;
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output};

use common::{HEIGHT, Served, WIDTH, files, number, png_size, scene_dir, stderr, text, tmp_dir};

/// The example client as the README starts it, from the repository's folder.
const INVOCATION: &str = "python3 docs/example_client.py";

fn root() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

fn client(port: u16, out: &Path, flags: &str) -> Output {
    let python = env::var("PYTHON").unwrap_or_else(|_| {
        let name = if cfg!(windows) { "python" } else { "python3" };
        name.to_owned()
    });
    let (_, script) = INVOCATION
        .split_once(' ')
        .expect("an interpreter and a script");
    Command::new(python)
        .arg(script)
        .args(["--port", &port.to_string(), "--out", text(out)])
        .args(flags.split_whitespace())
        .current_dir(root())
        .output()
        .expect("run Python")
}

/// Serves the small scene, its reference position 1 mm from the low end stop.
fn serve(dir: &Path) -> Served {
    common::serve(&["--scene", text(&scene_dir(dir)), "--subject-at", "1"])
}

#[test]
fn a_small_stack() {
    let dir = tmp_dir("client_stack");
    let served = serve(&dir);
    let out = dir.join("out");
    let output = client(served.address.port(), &out, "--at -0.3141 --at 0.2718");
    assert!(output.status.success(), "{}", stderr(&output));

    let printed = String::from_utf8(output.stdout).expect("UTF-8 output");
    let moves: Vec<(i64, i64)> = printed
        .lines()
        .filter_map(|line| {
            let (asked, reached) = line.strip_prefix("move_to ")?.split_once(" nm: reached ")?;
            Some((
                asked.parse().ok()?,
                reached.strip_suffix(" nm")?.parse().ok()?,
            ))
        })
        .collect();
    let asked: Vec<i64> = moves.iter().map(|&(asked, _)| asked).collect();
    assert_eq!(asked, [685_900, 1_271_800], "{printed}");
    for (asked, reached) in moves {
        assert!((asked - reached).abs() <= 2_500, "{printed}");
    }
    // The device's clock includes the second the rail settles before each shot.
    let camera = printed
        .lines()
        .find_map(|line| line.strip_prefix("camera: "))
        .expect("the camera's line");
    let camera: serde_json::Value = serde_json::from_str(camera).expect("JSON fields");
    assert!(number(&camera["now_s"]) >= 2.0, "{printed}");
    assert!(printed.contains("\nstate: "), "{printed}");

    assert_eq!(files(&out), ["shot_0001.png", "shot_0002.png"]);
    for photo in files(&out) {
        assert_eq!(png_size(&out.join(&photo)), (WIDTH, HEIGHT), "{photo}");
    }

    let readme = fs::read_to_string(root().join("README.md")).expect("the README");
    assert!(readme.contains(INVOCATION), "the README lacks {INVOCATION}");
}

#[test]
fn no_server() {
    let dir = tmp_dir("client_no_server");
    let port = TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("a free port")
        .port();
    let output = client(port, &dir.join("out"), "");
    let message = stderr(&output);
    assert_eq!(output.status.code(), Some(1), "{message}");
    assert_eq!(message.lines().count(), 1, "{message}");
    assert!(message.contains(&format!("127.0.0.1:{port}")), "{message}");
}

#[test]
fn a_refused_move() {
    let dir = tmp_dir("client_refused");
    let served = serve(&dir);
    let out = dir.join("out");
    let output = client(served.address.port(), &out, "--at 0.2 --at -5");
    let message = stderr(&output);
    assert_eq!(output.status.code(), Some(1), "{message}");
    assert!(message.starts_with("move_to: end_stop: "), "{message}");
    assert_eq!(files(&out), ["shot_0001.png"]);
}
