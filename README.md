<h1 align="center">FocusRailPhantom</h1>

<p align="center">
  <a href="https://github.com/jjjsood/FocusRailPhantom/releases"><img alt="Latest release" src="https://img.shields.io/github/v/release/jjjsood/FocusRailPhantom?include_prereleases&style=for-the-badge&logo=github&color=ea7b40"></a>
  <a href="https://github.com/jjjsood/FocusRailPhantom/actions/workflows/check.yml"><img alt="Build" src="https://img.shields.io/github/actions/workflow/status/jjjsood/FocusRailPhantom/check.yml?branch=develop&style=for-the-badge&logo=githubactions&logoColor=white&label=build"></a>
  <a href="LICENSE"><img alt="License: GPL v3" src="https://img.shields.io/badge/license-GPLv3-ea7b40?style=for-the-badge"></a>
  <img alt="Platforms: Linux, macOS, Windows" src="https://img.shields.io/badge/platforms-Linux%20%7C%20macOS%20%7C%20Windows-ea7b40?style=for-the-badge">
</p>

A simulated macro focus rail, turntable and camera, a device of its own: a
program that shoots focus stacks can be tried and tested against it without any
hardware. It imitates no real device.

It runs a stack by itself and writes the photos, or it serves the rail and the
camera on a local port for another program to drive. The turntable is part of
the Rust library only.

![Three shots of one stack: the focus moves from the front of the beetle to the back](docs/images/stack-frames.jpg)

*Three shots of the first stack below, converted to sRGB for the screen: the
focus moves from the front to the back.
Model [Cicindela campestris](https://sketchfab.com/3d-models/cicindela-campestris-b13a625c2e3b4b6aa26a27711a0cac39)
by DiNArDa, [CC-BY-4.0](http://creativecommons.org/licenses/by/4.0/), see the
[attribution](crates/focusrailphantom/scenes/cicindela_campestris_front/ATTRIBUTION.txt).*

## Getting it

### A download

The [releases page](https://github.com/jjjsood/FocusRailPhantom/releases) has one
archive per system. Each holds one folder with the program, the licence, this
file, `example_client.py`, and the scene's licence and credits as
`scene-LICENSE.txt` and `scene-ATTRIBUTION.txt`.

| System | Archive |
| --- | --- |
| Linux, x86_64, glibc 2.39 or newer (as in Ubuntu 24.04) | `focusrailphantom-<version>-linux-x86_64.tar.gz` |
| Windows, x86_64 | `focusrailphantom-<version>-windows-x86_64.zip` |
| macOS, Apple silicon | `focusrailphantom-<version>-macos-arm64.tar.gz` |

Unpack it and open a terminal in the folder. The programs are not signed: macOS
refuses to start a downloaded one until you have run this once:

```sh
xattr -d com.apple.quarantine focusrailphantom-cli
```

### The scene

The photos show a shipped scene, `cicindela_campestris_front`. It is compiled
into the library and so into the program, which it makes about 5.5 MB larger:
nothing is fetched and no scene folder has to be there. Its licence and credits
are in the scene folder's
[`LICENSE`](crates/focusrailphantom/scenes/cicindela_campestris_front/LICENSE)
and
[`ATTRIBUTION.txt`](crates/focusrailphantom/scenes/cicindela_campestris_front/ATTRIBUTION.txt).

A folder of your own works too: pass it as `--scene <folder>`. A folder
`scenes/cicindela_campestris_front/` beside the program is read instead of the
compiled-in scene. If there is none and `FOCUSRAILPHANTOM_SCENE_URL` names the
address of a folder that holds `cicindela_campestris_front/`, the program
downloads the scene from there into that place with `curl`.

### From source

With [Rust](https://rustup.rs/) installed:

```sh
git clone https://github.com/jjjsood/FocusRailPhantom
cd FocusRailPhantom
cargo build --release
```

The program is `target/release/focusrailphantom-cli`; write that where the
commands below say `./focusrailphantom-cli`. Use a `--release` build: without it
a photo takes more than a minute to compute.

## A first stack

The stack run moves the rail through a stack, fires once at each position and
writes the photos. Positions are in mm from the scene's reference position,
positive towards the subject; `--subject-at` puts that position on the rail. On
Windows the program is `.\focusrailphantom-cli.exe`.

```sh
./focusrailphantom-cli --start -2.5 --end 2.5 --step 0.25 --out stack
```

`--out` receives `shot_0001.png`, `shot_0002.png`, ... (16-bit linear RGB) and
`timing.csv`, one record per shot: the commanded and reached rail position in nm
from the low end stop, the times of the move, the release and the exposure in
seconds of simulated time, and how far the rail still swung at the shot. A photo
of the shipped scene takes about 5 s to compute. The same command writes the same
bytes. `--help` lists every flag.

`--scene` also takes a scene folder.

| `--rail` | |
| --- | --- |
| `fine-lead-screw` | A short, fine lead-screw rail for high magnification: small steps, slow, little slack. |
| `standard-stepper` (default) | An all-round stepper rail for close-up work: medium steps, speed and travel. |
| `long-travel` | A long, coarse rail for larger subjects: fast and far, with more slack and longer swinging. |

| `--camera` | |
| --- | --- |
| `mirrorless-electronic-shutter` (default) | A mirrorless body shooting on its electronic shutter: short lag, large buffer, power-hungry while awake. |
| `dslr-with-flash` | A DSLR with a flash: the flash recharge sets the pace, the battery lasts long. |
| `entry-body-small-buffer` | An entry-level body with a small buffer and a slow card: a long stack soon waits for the card. |

`--rail` and `--camera` also take the path of a TOML profile file; the shipped
ones are under `crates/focusrailphantom/profiles/`.

To test how a program takes a failure, set one when the run starts:
`--refuse-move` (the rail refuses its first move), `--misfire` (the camera's
first trigger fails), `--no-answer` (rail and camera do not answer) or
`--stuck-axis` (moves report success without moving). For the other ways a run
stops: `--not-homed` starts with a rail that does not know its position,
`--power-cut-before N` cuts its power before shot N, and `--battery-percent` and
`--card-free` start with less charge or space.

A run that stops early says why; the photos and records of the earlier shots
stay.

| Exit code | Meaning |
| --- | --- |
| 0 | the stack is complete |
| 1 | any other failure, such as a file that cannot be written |
| 2 | bad input, refused before the first move |
| 3 | the rail ran into an end stop |
| 4 | the card is full |
| 5 | the battery is empty |
| 6 | the rail's position is lost |
| 7 | the rail refused a move |
| 8 | the trigger failed |
| 9 | the rail or the camera does not answer |
| 10 | the rail did not reach the commanded position |

## A first stack from a program

`serve` runs the rail and the camera in real time on port 7878 of this computer
until it is stopped. A program in any language drives them with one JSON object
per line; the [interface reference](docs/interface.md) describes every request.

```sh
./focusrailphantom-cli serve </dev/null &
```

Once it has printed its `listening on` line, run the example client, which needs
Python 3 and nothing else. In a download:

```sh
python3 example_client.py
```

In a source checkout:

```sh
python3 docs/example_client.py
```

It homes the rail, shoots at 0.25 mm before and behind the reference position,
each time 1 s after the move so that the rail has settled (`--settle`), reads the
camera, and writes `shot_0001.png` and `shot_0002.png` into `photos/`, which has
to be new or empty (`--out`). `--at MM`, once per shot, picks other positions.
`kill %1` stops the server.

On Windows, or to type events, leave out `</dev/null &` and run `serve` in a
terminal of its own; the client's command is then `python` there.

## Events

A running `serve` can be made to fail the way a real setup does. Type the word
into its terminal, or send the request of the same name:

| Typed word | Request | What a client then meets |
| --- | --- | --- |
| `power_off` | `{"type":"power_off"}` | The rail loses power: `powered_off` on `move_to`, `home` and `position`. |
| `power_on` | `{"type":"power_on"}` | The power is back, the position is not: `not_homed` on `move_to` until `home`. |
| `empty_battery` | `{"type":"empty_battery"}` | `battery_empty` on every `fire` until `reset`. |

The request `{"type":"state"}` reads what the events changed and is never
refused. The other events (end stops, a full card, faults) are listed under
[Events](docs/interface.md#events).

## Using the library

The `focusrailphantom` crate gives a program the same parts to drive itself:

- `rail::Rail` moves, homes, stops and loses power.
- `turntable::Turntable` does the same for a table that turns, with angles in
  whole microdegrees.
- `camera::Camera` fires, or says why it took no shot; it never waits. It
  lists its exposure times with `offered_exposures` and takes one of them with
  `set_exposure`, from the next shot on. `offer_exposures` hands it a list, such
  as a profile's `offered_exposures_s`; without one it offers its `exposure_s`
  only. With `set_focus_drift` its focus drifts from a chosen shot on: it says
  so in `Capture::focus_drifted`, to be passed on in
  `image::Shot::focus_drifted`, and the shipped scene's photo then has no sharp
  part.
- `image::Scene` renders the photo for a rail offset, lens and aperture.
- `profile::RailProfile`, `profile::CameraProfile` and
  `profile::TurntableProfile` load shipped or TOML profiles. The shipped
  turntable profile lies in
  [`crates/focusrailphantom/profiles/turntable/`](crates/focusrailphantom/profiles/turntable/).
  A camera profile may list its exposure times in seconds, in ascending order,
  in the top-level key `offered_exposures_s`; `exposure_s` must be one of them.
- `clock::RealClock` runs the devices in real time; `clock::VirtualClock` lets
  time pass only when waited for or advanced.

`Rail`, `Camera` and `Turntable` take faults with `set_fault` and `clear_fault`;
a turntable takes the same faults as a rail.
The shipped scene is compiled into the library: `Scene::shipped` reads no file,
and a program that uses it grows by about 5.5 MB. The scene's licence and
credits are in `LICENSE` and `ATTRIBUTION.txt` of
[its folder](crates/focusrailphantom/scenes/cicindela_campestris_front/); pass
them on with such a program.

## Licence

GPL-3.0-only, see [LICENSE](LICENSE).

The scene data under `crates/focusrailphantom/scenes/` is not code and is not
under the GPL: each scene folder states its own licence in `LICENSE` and credits
its assets in `ATTRIBUTION.txt`, as the
[attribution of the shipped scene](crates/focusrailphantom/scenes/cicindela_campestris_front/ATTRIBUTION.txt)
does.

## Checks

`tools/check-all.sh` runs format, lints, tests and the dependency licence check
(needs [cargo-deny](https://github.com/EmbarkStudios/cargo-deny)) and fails if
any of them fails. The tests need Python 3 for the example client.

| Option | Runs |
| --- | --- |
| `--quick` | everything; the workspace is small enough |
| `--static` | the checks that build nothing: format, licences, source names |
| `--selftest` | breaks a scratch copy once per check and expects each to fail |

Enable the pre-commit hook (`--static`) with `git config core.hooksPath .githooks`.
