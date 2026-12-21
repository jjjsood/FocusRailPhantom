// SPDX-License-Identifier: GPL-3.0-only
// Each test file uses its own share of these.
#![allow(dead_code)]

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

pub const WIDTH: u32 = 64;
pub const HEIGHT: u32 = 48;

/// An empty folder of this test's own.
pub fn tmp_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    if dir.exists() {
        fs::remove_dir_all(&dir).expect("remove the old folder");
    }
    fs::create_dir_all(&dir).expect("create the folder");
    dir
}

/// Writes a small scene under `parent`: two textured planes 1 mm before and
/// behind the focus, so it takes photos from about -1 mm to 1 mm. Its sensor is
/// small enough for the swing of a shipped rail to show.
pub fn scene_dir(parent: &Path) -> PathBuf {
    let dir = parent.join("scene");
    fs::create_dir_all(&dir).expect("create the scene folder");
    let meta = format!(
        r#"{{"resolution": [{WIDTH}, {HEIGHT}],
            "camera": {{"focal_mm": 100, "sensor_width_mm": 0.2, "focus_m": 0.12}},
            "image": {{"file": "image.png"}},
            "depth": {{"file": "depth.f32", "background": 1e10}}}}"#
    );
    fs::write(dir.join("scene.json"), meta).expect("write scene.json");

    let pixels = || (0..HEIGHT).flat_map(|y| (0..WIDTH).map(move |x| (x, y)));
    let samples: Vec<u8> = pixels()
        .flat_map(|(x, y)| {
            // Grey noise in blocks of two pixels.
            let v = (x / 2).wrapping_mul(73_856_093) ^ (y / 2).wrapping_mul(19_349_663);
            let grey = ((v ^ (v >> 13)).wrapping_mul(1_274_126_177) >> 16) as u16;
            [grey; 3].map(u16::to_be_bytes).concat()
        })
        .collect();
    let file = File::create(dir.join("image.png")).expect("create image.png");
    let mut encoder = png::Encoder::new(file, WIDTH, HEIGHT);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Sixteen);
    let mut writer = encoder.write_header().expect("PNG header");
    writer.write_image_data(&samples).expect("PNG data");
    writer.finish().expect("PNG end");

    let depth: Vec<u8> = pixels()
        .flat_map(|(x, _)| (if x < WIDTH / 2 { 0.119f32 } else { 0.121 }).to_le_bytes())
        .collect();
    fs::write(dir.join("depth.f32"), depth).expect("write depth.f32");
    dir
}

pub fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_focusrailphantom-cli"))
        .args(args)
        .output()
        .expect("run the program")
}

/// A program serving its interface, stopped when dropped.
pub struct Served {
    child: Child,
    /// The program's input, until it is closed.
    stdin: Option<ChildStdin>,
    pub start_line: String,
    pub address: SocketAddr,
    /// What the program prints after the start line.
    pub stdout: BufReader<ChildStdout>,
}

/// Starts `serve` with `flags` on a free port.
pub fn serve(flags: &[&str]) -> Served {
    let mut child = Command::new(env!("CARGO_BIN_EXE_focusrailphantom-cli"))
        .args(["serve", "--port", "0"])
        .args(flags)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("run the program");
    let mut stdout = BufReader::new(child.stdout.take().expect("a piped output"));
    let mut start_line = String::new();
    stdout.read_line(&mut start_line).expect("the start line");
    let address = start_line
        .strip_prefix("listening on ")
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|address| address.parse().ok());
    let Some(address) = address else {
        panic!("no address in {start_line:?}");
    };
    Served {
        stdin: child.stdin.take(),
        child,
        start_line,
        address,
        stdout,
    }
}

impl Served {
    /// A greeted connection, once the program is free for one.
    pub fn connect(&self) -> Client {
        for _ in 0..1_000 {
            let mut client = Client::open(self.address);
            let greeting = client.receive();
            if greeting["type"] == "hello" {
                assert_eq!(greeting["interface"], 1);
                return client;
            }
            assert_eq!(greeting["code"], "busy", "{greeting}");
            thread::sleep(Duration::from_millis(10));
        }
        panic!("the program stayed busy");
    }

    /// The next line the program prints, without its newline.
    pub fn printed(&mut self) -> String {
        let mut line = String::new();
        self.stdout.read_line(&mut line).expect("a printed line");
        line.trim_end_matches('\n').to_owned()
    }

    /// Writes `line` on the program's input.
    pub fn type_line(&mut self, line: &str) {
        let input = self.stdin.as_mut().expect("an open input");
        writeln!(input, "{line}").expect("type a line");
    }

    /// Types `word` and returns the next printed line.
    pub fn type_word(&mut self, word: &str) -> String {
        self.type_line(word);
        self.printed()
    }

    pub fn close_input(&mut self) {
        self.stdin = None;
    }

    /// Stops the program.
    pub fn kill(&mut self) {
        self.child.kill().expect("stop the program");
        self.child.wait().expect("the program's end");
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        // Stopping a stopped program fails, which is fine here.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// One connection to the interface: a JSON object per line.
pub struct Client {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
}

impl Client {
    pub fn open(address: SocketAddr) -> Self {
        let writer = TcpStream::connect(address).expect("connect");
        writer
            .set_read_timeout(Some(Duration::from_secs(30)))
            .expect("a read timeout");
        let reader = BufReader::new(writer.try_clone().expect("clone the socket"));
        Self { reader, writer }
    }

    pub fn send(&mut self, bytes: impl AsRef<[u8]>) {
        self.writer.write_all(bytes.as_ref()).expect("send");
    }

    /// The next line, or `None` when the program has closed the connection.
    pub fn line(&mut self) -> Option<Value> {
        let mut line = String::new();
        let read = self.reader.read_line(&mut line).expect("receive");
        (read > 0).then(|| serde_json::from_str(&line).expect("a JSON line"))
    }

    pub fn receive(&mut self) -> Value {
        self.line().expect("an open connection")
    }

    /// Sends one request and returns the next reply.
    pub fn request(&mut self, request: Value) -> Value {
        self.send(format!("{request}\n"));
        self.receive()
    }
}

/// The reply, asserted to be `ok`.
#[track_caller]
pub fn ok(reply: Value) -> Value {
    assert_eq!(reply["type"], "ok", "{reply}");
    reply
}

/// The reply, asserted to be an error of `code`.
#[track_caller]
pub fn refused(reply: Value, code: &str) -> Value {
    assert_eq!(reply["type"], "error", "{reply}");
    assert_eq!(reply["code"], code, "{reply}");
    assert!(reply["detail"].is_string(), "{reply}");
    reply
}

pub fn number(value: &Value) -> f64 {
    value
        .as_f64()
        .unwrap_or_else(|| panic!("no number: {value}"))
}

pub fn integer(value: &Value) -> i64 {
    value
        .as_i64()
        .unwrap_or_else(|| panic!("no integer: {value}"))
}

pub fn position(client: &mut Client) -> Value {
    ok(client.request(json!({"type": "position"})))["position_nm"].take()
}

pub fn move_to(position_nm: i64) -> Value {
    json!({"type": "move_to", "position_nm": position_nm})
}

/// A path as an argument of the program.
pub fn text(path: &Path) -> &str {
    path.to_str().expect("a UTF-8 path")
}

/// An absolute path as a `file:` address, with a Windows drive letter too.
pub fn file_url(path: &Path) -> String {
    let path = text(path).replace('\\', "/");
    format!("file:///{}", path.trim_start_matches('/'))
}

/// Width and height of a photo, asserted to be a 16-bit RGB PNG.
#[track_caller]
pub fn png_size(path: &Path) -> (u32, u32) {
    let file = File::open(path).expect("open the photo");
    let reader = png::Decoder::new(BufReader::new(file))
        .read_info()
        .expect("a PNG");
    let info = reader.info();
    assert_eq!(
        (info.color_type, info.bit_depth),
        (png::ColorType::Rgb, png::BitDepth::Sixteen),
        "{path:?}"
    );
    (info.width, info.height)
}

/// Runs a stack of `scene` into `out`, with `flags` as one string of arguments.
pub fn stack(scene: &Path, out: &Path, flags: &str) -> Output {
    let mut args = vec!["--scene", text(scene), "--out", text(out)];
    args.extend(flags.split_whitespace());
    run(&args)
}

/// The files of a stack of `shots` photos, in the order [`files`] lists them.
pub fn outputs(shots: usize) -> Vec<String> {
    let mut names: Vec<String> = (1..=shots).map(|n| format!("shot_{n:04}.png")).collect();
    names.push("timing.csv".to_owned());
    names
}

pub fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// The names of the files in `dir`, in order.
pub fn files(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("read the folder")
        .map(|entry| {
            let name = entry.expect("read the folder").file_name();
            name.into_string().expect("a UTF-8 name")
        })
        .collect();
    names.sort();
    names
}

/// The records of `dir`'s timing file, each a list of its fields; the header is
/// checked and left out.
pub fn rows(dir: &Path) -> Vec<Vec<String>> {
    let text = fs::read_to_string(dir.join("timing.csv")).expect("timing.csv");
    let mut lines = text.lines();
    assert_eq!(
        lines.next(),
        Some(
            "shot,file,commanded_nm,reached_nm,move_start_s,move_end_s,fire_s,\
             exposure_start_s,exposure_end_s,residual_nm"
        )
    );
    lines
        .map(|line| line.split(',').map(str::to_owned).collect())
        .collect()
}
