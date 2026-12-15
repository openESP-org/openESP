use gilrs::{Axis, Button, Gilrs};

const DEADZONE: f64 = 0.08;
const CHANGE: f64 = 0.002;

/// Flight controls from the first connected gamepad or flight stick.
/// Left stick is aileron and elevator, right stick X is rudder and
/// right stick Y is throttle. Keyboard control keeps working; gamepad
/// axes only dispatch when they actually move.
pub(super) struct Gamepad {
    gilrs: Option<Gilrs>,
    axes: [f64; 4],
    throttle_armed: bool,
    buttons: [bool; 4],
    reported: bool,
}

pub(super) struct Input {
    pub events: Vec<(&'static str, f64)>,
    pub brakes: bool,
}

fn shape(value: f64) -> f64 {
    let value = value.clamp(-1.0, 1.0);
    if value.abs() <= DEADZONE {
        return 0.0;
    }
    let scaled = (value.abs() - DEADZONE) / (1.0 - DEADZONE);
    // Mild expo so small deflections stay precise around centre.
    value.signum() * scaled * (0.7 + 0.3 * scaled * scaled)
}

impl Gamepad {
    pub(super) fn new() -> Self {
        let gilrs = match Gilrs::new() {
            Ok(gilrs) => Some(gilrs),
            Err(error) => {
                eprintln!("gamepad input unavailable: {error}");
                None
            }
        };
        Self {
            gilrs,
            axes: [0.0; 4],
            throttle_armed: false,
            buttons: [false; 4],
            reported: false,
        }
    }

    pub(super) fn poll(&mut self) -> Input {
        let mut input = Input {
            events: Vec::new(),
            brakes: false,
        };
        let Some(gilrs) = &mut self.gilrs else {
            return input;
        };
        while gilrs.next_event().is_some() {}
        let Some((_, pad)) = gilrs.gamepads().find(|(_, pad)| pad.is_connected()) else {
            self.axes = [0.0; 4];
            self.buttons = [false; 4];
            return input;
        };
        if !self.reported {
            eprintln!("gamepad connected: {}", pad.name());
            self.reported = true;
        }
        // gilrs stick Y is negative when pushed up, which matches the
        // elevator convention here: pull back (positive) pitches up.
        let raw = [
            f64::from(pad.value(Axis::LeftStickX)),
            f64::from(pad.value(Axis::LeftStickY)),
            f64::from(pad.value(Axis::RightStickX)),
            f64::from(pad.value(Axis::RightStickY)),
        ];
        let names = [
            "AXIS_AILERONS_SET",
            "AXIS_ELEVATOR_SET",
            "AXIS_RUDDER_SET",
            "AXIS_THROTTLE_SET",
        ];
        for (index, value) in raw.into_iter().enumerate() {
            let shaped = shape(value);
            if index == 3 {
                // Do not snap the throttle to idle just because a pad
                // connected; arm it on the first real deflection.
                if shaped.abs() > 0.0 {
                    self.throttle_armed = true;
                }
                if !self.throttle_armed {
                    continue;
                }
                let throttle = -shaped;
                if (throttle - self.axes[index]).abs() > CHANGE {
                    self.axes[index] = throttle;
                    input.events.push((names[index], throttle * 16383.0));
                }
                continue;
            }
            if (shaped - self.axes[index]).abs() > CHANGE {
                self.axes[index] = shaped;
                input.events.push((names[index], shaped * 16383.0));
            }
        }
        input.brakes = pad.is_pressed(Button::South);
        let buttons = [
            (Button::East, "GEAR_TOGGLE"),
            (Button::North, "FLAPS_INCR"),
            (Button::West, "FLAPS_DECR"),
            (Button::Start, "SPOILERS_TOGGLE"),
        ];
        for (index, (button, event)) in buttons.into_iter().enumerate() {
            let pressed = pad.is_pressed(button);
            if pressed && !self.buttons[index] {
                input.events.push((event, 0.0));
            }
            self.buttons[index] = pressed;
        }
        input
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deadzone_and_expo_shape_axes() {
        assert_eq!(shape(0.0), 0.0);
        assert_eq!(shape(DEADZONE), 0.0);
        assert_eq!(shape(-DEADZONE), 0.0);
        assert!((shape(1.0) - 1.0).abs() < 1e-9);
        assert!((shape(-1.0) + 1.0).abs() < 1e-9);
        assert_eq!(shape(2.0), shape(1.0));
        // Expo keeps half deflection below half output.
        assert!(shape(0.54) > 0.0 && shape(0.54) < 0.5);
        assert!(shape(-0.54) < 0.0 && shape(-0.54) > -0.5);
    }
}
