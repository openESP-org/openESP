# Joystick, yoke, pedals and throttle controls

openESP reads every connected stick, yoke, rudder pedal set,
throttle quadrant and gamepad at the same time. Bindings live in a
human-editable `controls.cfg`. On first run the generic profile
below is written there so you can edit it in place.

Config location:

- Windows: `%APPDATA%\openESP\controls.cfg`
- macOS: `~/Library/Application Support/openESP/controls.cfg`
- Linux: `$XDG_CONFIG_HOME/openesp/controls.cfg`, or
  `~/.config/openesp/controls.cfg`

Pass `--controls <path>` to use a different file. If the file is
invalid, openESP prints the line that failed and falls back to the
generic profile instead of refusing to start. Connected devices are
printed at startup with their name and USB vendor:product ids,
which is what you need to write bindings for them.

Keyboard control keeps working alongside hardware. Centred axes
only dispatch when deflected or moved, and lever axes do not snap
on connect unless they sit at either end of their travel, so
plugging a gamepad in does not override the keyboard.

## Generic defaults

Devices are grouped by name into roles: names containing `pedal`
are pedals, names containing `quadrant` or `throttle` are a
quadrant, everything else (stick, yoke, gamepad) is a stick.

Stick, yoke or gamepad:

| Axis | Function |
| --- | --- |
| left_x | aileron |
| left_y | elevator |
| right_x | rudder |
| left_z | rudder (twist grip) |
| right_y | throttle, reversed |
| right_z | throttle, reversed (slider) |

Pedals:

| Axis | Function |
| --- | --- |
| left_z | rudder |
| left_x | left toe brake |
| left_y | right toe brake |

Quadrant:

| Axis | Function |
| --- | --- |
| left_x | throttle1, reversed |
| left_y | throttle2, reversed |
| left_z | throttle3, reversed |

Buttons and hat on any device:

| Button | Function |
| --- | --- |
| south | brakes (both, held) |
| east | gear toggle |
| north | flaps increase |
| west | flaps decrease |
| start | spoilers toggle |
| hat_up | elevator trim down (repeats while held) |
| hat_down | elevator trim up (repeats while held) |
| hat_left | rudder trim left (repeats while held) |
| hat_right | rudder trim right (repeats while held) |
| left_trigger | left brake (held) |
| right_trigger | right brake (held) |

Centred axes (aileron, elevator, rudder, trims) default to
deadzone 0.08 and expo 0.3. Levers default to deadzone 0.02 at
each end and no expo. Hardware varies a lot in which named axis a
lever lands on, so treat the generic layout as a starting point
and pin real bindings in the config.

## Config format

```ini
[default]
axis <device> <axis> <function> [key=value ...]
button <device> <button> <function>
hat <device> <hat direction> <function>

[aircraft:Cessna Skyhawk]
axis quadrant right_x mixture reverse=true
```

- `<device>` is `*` for every device, `role:stick`,
  `role:pedals` or `role:quadrant`, a USB id pair in hex such as
  `046d:c215`, or any text that appears in the device name,
  matched case-insensitively. Device names cannot contain spaces
  in a binding; use a distinctive word from the name, such as
  `pedals` or `t.16000m`.
- `[default]` is the global profile. `[aircraft:<title>]` layers
  over it for the aircraft whose title matches, case-insensitively.
  A binding in an aircraft section replaces the default binding
  for the same function on the same device selector; everything
  else is inherited. `[aircraft:*]` layers over the default for
  every aircraft.
- Lines starting with `;` or `#` are comments.

Axis names: `left_x`, `left_y`, `left_z`, `right_x`, `right_y`,
`right_z`, `dpad_x`, `dpad_y` (also `hat_x`, `hat_y`), and
`raw:<code>` for axes the mapping database cannot name, such as
extra quadrant levers. Raw codes are platform specific: a raw
binding written on Windows will not match on Linux. The startup
log prints each device; to find a raw code, assign a function to
candidate codes or watch which binding moves. There is no
assignment UI yet.

Button names: `south`, `east`, `north`, `west`, `c`, `z`,
`left_trigger`, `left_trigger2`, `right_trigger`,
`right_trigger2`, `select`, `start`, `mode`, `left_thumb`,
`right_thumb`, `hat_up`, `hat_down`, `hat_left`, `hat_right`
(also `dpad_up` and friends), and `raw:<code>`. Hats that report
as axes instead of buttons are converted to hat directions.

Axis functions: `aileron`, `elevator`, `rudder`, `throttle`,
`throttle1` to `throttle4`, `mixture`, `mixture1` to `mixture4`,
`prop`, `prop1` to `prop4`, `elevator_trim`, `aileron_trim`,
`rudder_trim`, `flaps`, `spoilers`, `left_brake`, `right_brake`,
`reverse_thrust`, `reverse_thrust1` to `reverse_thrust4`, and
`collective`. Collective currently drives the throttle lever,
which is what FSX helicopters use; there is no helicopter flight
model yet. An axis for a system the aircraft does not have, such
as mixture on a jet, is reported once and otherwise ignored.

Button functions: `brakes`, `left_brake`, `right_brake`,
`parking_brake`, `gear_toggle`, `gear_up`, `gear_down`,
`flaps_incr`, `flaps_decr`, `flaps_up`, `flaps_down`,
`spoilers_toggle`, `spoilers_arm_toggle`, `elevator_trim_up`,
`elevator_trim_down`, `aileron_trim_left`, `aileron_trim_right`,
`rudder_trim_left`, `rudder_trim_right`, `throttle_incr`,
`throttle_decr`, `throttle_full`, `throttle_cut`,
`mixture_rich`, `mixture_lean`, `prop_hi`, `prop_lo`. Brakes stay
on while held, trim and throttle steps repeat while held, and
everything else fires once per press.

Axis options:

| Option | Meaning |
| --- | --- |
| `min`, `center`, `max` | Raw values at full low, rest or mid travel, and full high, for calibration. Needs min < center < max. Default -1, 0, 1. |
| `deadzone` | 0 to 0.9. Around the centre for centred axes, trimmed off each end for levers. |
| `expo` | 0 linear to 1 full expo: softer centre, full deflection at the ends. |
| `sensitivity` | 0.1 to 3. Output scale, clamped at full deflection. |
| `reverse` | `true` or `false`. Most throttle levers read -1 at full forward and need `reverse=true`. |

Example: a twin quadrant with mixture and prop levers, pedals
with toe brakes, and a yoke, pinned by name words:

```ini
[default]
axis yoke left_x aileron deadzone=0.04 expo=0.2
axis yoke left_y elevator deadzone=0.04 expo=0.2
axis pedals left_z rudder deadzone=0.03
axis pedals left_x left_brake
axis pedals left_y right_brake
axis quadrant left_x throttle1 reverse=true
axis quadrant left_y throttle2 reverse=true
axis quadrant left_z prop reverse=true
axis quadrant right_x mixture reverse=true
axis quadrant right_y spoilers
axis quadrant right_z flaps
button yoke hat_down elevator_trim_up
button yoke hat_up elevator_trim_down
button quadrant east gear_toggle
button quadrant north flaps_incr
button quadrant west flaps_decr
```

## Force feedback

Not driven yet. gilrs can play canned rumble-style effects, but
that is not stick force feedback: there is no centering spring,
trim force or stall buffet model, and no per-device force
calibration. The startup log reports whether a device claims
force feedback support. Real FFB needs a force model fed by air
loads and trim state, which does not exist in the sim yet.
