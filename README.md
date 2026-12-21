# FocusRailPhantom

A library that simulates a macro focus rail and its camera, for testing focus
stacking software without the hardware. It imitates no real device.

## Licence

GPL-3.0-only, see [LICENSE](LICENSE).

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
