# FocusRailPhantom

A library that simulates a macro focus rail and its camera, for testing focus
stacking software without the hardware. It imitates no real device.

## Running a stack

`focusrailphantom-cli` moves the rail through a stack, fires once at each
position and writes the photos. Positions are in mm from the scene's reference
position, positive towards the subject; `--subject-at` puts that position on the
rail.

```sh
cargo run --release -p focusrailphantom-cli -- \
    --start -2.5 --end 2.5 --step 0.25 --out stack
```

`--out` receives `shot_0001.png`, `shot_0002.png`, ... (16-bit linear RGB) and
`timing.csv`, one record per shot: the commanded and reached rail position in nm
from the low end stop, the times of the move, the release and the exposure in
seconds of simulated time, and how far the rail still swung at the shot. A photo
of the shipped scene takes about 5 s to compute in a `--release` build. The same
command writes the same bytes. `--help` lists every flag.

The shipped scene is `cicindela_campestris_front`; `--scene` also takes a scene
folder.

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

## Using the library

The `focusrailphantom` crate gives a program the same parts to drive itself:

- `rail::Rail` moves, homes, stops and loses power.
- `camera::Camera` fires, or says why it took no shot; it never waits.
- `image::Scene` renders the photo for a rail offset, lens and aperture.
- `profile::RailProfile` and `profile::CameraProfile` load shipped or TOML
  profiles.
- `clock::RealClock` runs the devices in real time; `clock::VirtualClock` lets
  time pass only when waited for or advanced.

`Rail` and `Camera` take faults with `set_fault` and `clear_fault`. Shipped
scenes are read from the crate's source folder, which has to stay where it was
built.

## Licence

GPL-3.0-only, see [LICENSE](LICENSE).

The scene data under `crates/focusrailphantom/scenes/` is not code and is not
under the GPL: each scene folder states its own licence in `LICENSE` and credits
its assets in `ATTRIBUTION.txt`.

## Checks

`tools/check-all.sh` runs format, lints, tests and the dependency licence check
(needs [cargo-deny](https://github.com/EmbarkStudios/cargo-deny)) and fails if
any of them fails.

| Option | Runs |
| --- | --- |
| `--quick` | everything; the workspace is small enough |
| `--static` | the checks that build nothing: format, licences, source names |
| `--selftest` | breaks a scratch copy once per check and expects each to fail |

Enable the pre-commit hook (`--static`) with `git config core.hooksPath .githooks`.
