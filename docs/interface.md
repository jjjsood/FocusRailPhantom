# The `serve` interface

`focusrailphantom-cli serve` builds one rail and one camera, runs them on the
real clock and serves them on a TCP port of the loopback address until it is
stopped. A program in any language drives them with one JSON object per line.

It takes the device flags of a stack run (`--scene`, `--rail`, `--camera`,
`--subject-at`, `--f-number`, `--battery-percent`, `--card-free`,
`--not-homed`) and `--port` (default 7878; 0 picks a free port). The exit code
is 1 when it cannot listen and 2 on bad input.

The terminal shows the bound address first, then one line per request: its type
and `ok` or the error code, with `-` for a line that names no type. Events can
also be typed there: see [Events](#events).

## Framing

- Both sides send one JSON object per line, in UTF-8, ended by `\n`.
- A request line holds at most 65536 bytes before its `\n`. A longer one is
  skipped and answered `bad_request` with the `id` `null`.
- On connect the program sends `{"interface":1,"type":"hello"}`. The number is
  the interface version; it changes with an incompatible change.
- A request has a `type` and may have an `id`, any JSON value. Fields it does
  not know are ignored.
- Every request gets one reply with the same `id`, or `null` without one. Its
  `type` is `ok`, or `error` with a `code` from the table below, a `detail` for
  people to read, and the fields of that code.
- Requests run side by side, so that a `stop` reaches a running move, and
  replies can come in another order. Match them by `id`, and wait for a reply
  before sending a request that depends on it. A `stop` or a `reset` sent after
  a move applies to that move, without waiting for anything.
- One client at a time: a second connection gets one `busy` error and is closed.
- Closing the connection stops a running move. Until the rail stands, a new
  connection still gets `busy`.

Positions are whole nanometres from the rail's low end stop, growing towards the
subject; `subject_at_nm` is where the scene's reference position lies. Times are
seconds on the device's clock, which starts at 0 with the program and again with
a `reset`.

## Requests

| Request | Fields | Effect | Fields of the `ok` reply |
|---|---|---|---|
| `home` | | Drives to the low end stop; replies when there. | `position_nm` |
| `move_to` | `position_nm` | Moves to the nearest microstep; replies when there. | `position_nm` |
| `stop` | | Ends a running move; `ok` also when none runs. | |
| `position` | | Reads where the rail is. | `position_nm`, `carriage_nm`, `subject_at_nm` |
| `fire` | | Takes a shot if the camera is ready; never waits. | `shot`, `offset_nm`, `f_number`, `shake_nm`, `now_s` |
| `photo` | `shot` | Returns the photo of that shot. | `shot`, `png` |
| `camera` | | Reads the camera without waking it. | `ready`, `reason`, `ready_at_s`, `now_s`, `asleep`, `battery_percent`, `card_free`, `buffered`, `shots` |
| `reset` | | Puts rail and camera back into their start state, with no shots. | |
| `state` | | Reads what the events change. Never refused. | `powered`, `position_nm`, `carriage_nm`, `end_stop`, `battery_empty`, `card_full`, `faults` |
| `end_stop_low` | | Drives into the low end stop; replies when there. | `side`, `position_nm` |
| `end_stop_high` | | Drives into the high end stop; replies when there. | `side`, `position_nm` |
| `empty_battery` | | Empties the battery. | |
| `fill_card` | | Leaves no free space on the card. | |
| `power_off` | | Cuts the rail's power. | |
| `power_on` | | Restores the rail's power. | |
| `set_refuse_move` | | Makes the rail refuse the next move. | |
| `clear_refuse_move` | | Takes that back. | |
| `set_misfire` | | Makes the next shot's trigger fail. | |
| `clear_misfire` | | Takes that back. | |
| `set_no_answer` | | Makes rail and camera stop answering. | |
| `clear_no_answer` | | Makes them answer again. | |
| `set_stuck_axis` | | Makes every move report success without moving. | |
| `clear_stuck_axis` | | Frees the axis. | |

- `position_nm` is the position the rail has counted to, `null` while unknown;
  `home` and `move_to` carry it in an error reply too. `carriage_nm` is where
  the carriage really is, which trails the motor by the backlash.
- `position` is refused `no_answer` or `powered_off`, and `camera` `no_answer`,
  like the commands of that device. `state` answers in either case.
- In `state`, `end_stop` is `low`, `high` or `null`, `powered` is the rail's
  power, and `faults` lists the faults that are set: `refuse_move`, `misfire`,
  `no_answer` and `stuck_axis`.
- `shot` counts from 1. `offset_nm` is the camera's position from the scene's
  reference position, `shake_nm` how far it swings during the exposure.
- `ready` is `false` while a `fire` would have to wait; `reason` and
  `ready_at_s` then say why and until when, and are `null` otherwise. It says
  nothing about the card or the battery: see `card_free` and `battery_percent`.
- `buffered` shots are still being written to the card. `shots` counts the
  shots taken since the start.
- A `fire` on a sleeping camera wakes it and is answered `not_ready`.
- In an `end_stop` reply at the high end stop, the counted `position_nm` can lie
  past the stop by the rail's backlash, while the carriage is at the stop.
- With the axis stuck, the `ok` reply to `end_stop_low` or `end_stop_high` has
  no `side`.

## Events

Each event is a request, and the same name is a word to type on the program's
standard input, one per line, while a client is connected or not. The program
prints the word and `ok` or the error code, as for a request. A blank line is
skipped, another word prints the list of words and changes nothing, and the end
of the input leaves the program serving. In a shell with job control, a program
started in the background is suspended when it reads the terminal; give it
`</dev/null` there.

The two end stop events are moves: they are refused `moving` while another move
runs, `stop` ends them, and like any move they can be refused by a fault or a
missing power.

| Request and word | A client then meets | Until |
|---|---|---|
| `end_stop_low` | `end_stop` with `side` `low` on a `move_to` further out; `not_homed` if the position is unknown. | A move inwards. |
| `end_stop_high` | `end_stop` with `side` `high` on a `move_to` further out; `not_homed` if the position is unknown. | A move inwards, or `home`. |
| `empty_battery` | `battery_empty` on every `fire`. | `reset`. |
| `fill_card` | `card_full` on every `fire`; `buffered` shots are still written. | `reset`. |
| `power_off` | `powered_off` on `move_to`, `home`, `position` and another `power_off`; a running move ends with it. The camera keeps answering. | `power_on`, or `reset`. |
| `power_on` | After a power cut, `position_nm` is `null` and `move_to` is refused `not_homed`. | `home`, or `reset`. |
| `set_refuse_move` | `move_refused` on the next move. | That move, `clear_refuse_move` or `reset`. |
| `clear_refuse_move` | The next move runs. | |
| `set_misfire` | `misfire` on the next `fire` that would take a shot. | That `fire`, `clear_misfire` or `reset`. |
| `clear_misfire` | The next `fire` takes its shot. | |
| `set_no_answer` | `no_answer` on `move_to`, `home`, `stop`, `position`, `fire` and `camera`; the connection stays open. A move under way runs to its end. | `clear_no_answer` or `reset`; the power switch does not clear it. |
| `clear_no_answer` | Rail and camera answer again. | |
| `set_stuck_axis` | `ok` on every move, with the rail where it was. | `clear_stuck_axis` or `reset`. |
| `clear_stuck_axis` | Moves run again. | |

## Codes

| Code | Meaning | Further fields |
|---|---|---|
| `bad_request` | The line is not a JSON object. | |
| `unknown_request` | No request has this `type`. | |
| `bad_field` | A field is missing, of the wrong type or out of range. | `field` |
| `busy` | Another client is connected. | |
| `powered_off` | The rail has no power. | `position_nm` on a move |
| `not_homed` | The position is unknown until `home`. | `position_nm` |
| `moving` | A move is running, which refuses another move and a `reset`. | `position_nm` on a move |
| `stopped` | The move was stopped on its way. | `position_nm` |
| `end_stop` | The move ran into an end stop. | `side` (`low` or `high`), `position_nm` |
| `move_refused` | The rail refused this one move. | `position_nm` |
| `no_answer` | The rail or the camera does not answer. | `position_nm` on a move |
| `not_ready` | The camera cannot shoot before `ready_at_s`. | `reason` (`exposing`, `flash_recharging`, `buffer_full` or `asleep`), `ready_at_s`, `now_s` |
| `card_full` | The card holds no more shots. | |
| `battery_empty` | The battery has no charge for a shot. | |
| `misfire` | The trigger failed and no shot was taken. | |
| `unknown_shot` | No shot has this number since the start or the last `reset`. | |
| `no_photo` | The photo cannot be made, as for a shot taken outside the scene's travel. | |

## Photo

`png` is a PNG file in base64 (standard alphabet, with padding): 16-bit RGB in
linear light (gamma 1.0), at the scene's resolution. It shows the moment of the
shot; fetched again after further moves, it is the same picture.

## Example

Start `focusrailphantom-cli serve` and connect, for instance with
`nc 127.0.0.1 7878`. Lines marked `>` are sent, lines marked `<` received;
numbers that depend on the clock differ from run to run. Send the two `fire`
lines together, so that the second arrives during the first exposure. The `png`
is shortened here.

```
< {"interface":1,"type":"hello"}
> {"id":1,"type":"home"}
< {"id":1,"position_nm":0,"type":"ok"}
> {"id":2,"type":"move_to","position_nm":49500000}
< {"id":2,"position_nm":49500000,"type":"ok"}
> {"id":3,"type":"position"}
< {"carriage_nm":49485000,"id":3,"position_nm":49500000,"subject_at_nm":50000000,"type":"ok"}
> {"id":4,"type":"fire"}
> {"id":5,"type":"fire"}
< {"f_number":8.0,"id":4,"now_s":10.152916322,"offset_nm":-515000,"shake_nm":5409.678500663114,"shot":1,"type":"ok"}
< {"code":"not_ready","detail":"the camera is exposing; ready at 10.182912242s","id":5,"now_s":10.152991261,"ready_at_s":10.182912242,"reason":"exposing","type":"error"}
> {"id":6,"type":"camera"}
< {"asleep":false,"battery_percent":99.94350477792432,"buffered":1,"card_free":2999,"id":6,"now_s":10.193307377,"ready":true,"ready_at_s":null,"reason":null,"shots":1,"type":"ok"}
> {"id":7,"type":"photo","shot":1}
< {"id":7,"png":"iVBORw0KGgo...","shot":1,"type":"ok"}
> {"id":8,"type":"move_to","position_nm":120000000}
< {"code":"end_stop","detail":"the move ran into the high end stop","id":8,"position_nm":100015000,"side":"high","type":"error"}
```
