//! Joystick, yoke, pedal and throttle-quadrant profiles.
//!
//! Pure logic only: config parsing, calibration and shaping, and the
//! mapping from a device snapshot to simulator events. The gilrs
//! adapter in `gamepad.rs` feeds snapshots in, so everything here is
//! testable with synthetic input and no hardware. See CONTROLS.md.

use std::collections::HashMap;

/// One physical axis as gilrs names it, or a raw platform code for
/// axes gilrs cannot name (extra quadrant levers, pedal toe brakes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum AxisId {
    LeftStickX,
    LeftStickY,
    LeftZ,
    RightStickX,
    RightStickY,
    RightZ,
    DPadX,
    DPadY,
    Raw(u32),
}

impl AxisId {
    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "left_x" | "x" => Self::LeftStickX,
            "left_y" | "y" => Self::LeftStickY,
            "left_z" | "z" => Self::LeftZ,
            "right_x" | "rx" => Self::RightStickX,
            "right_y" | "ry" => Self::RightStickY,
            "right_z" | "rz" => Self::RightZ,
            "dpad_x" | "hat_x" => Self::DPadX,
            "dpad_y" | "hat_y" => Self::DPadY,
            _ => Self::Raw(text.strip_prefix("raw:")?.parse().ok()?),
        })
    }

    fn name(self) -> String {
        match self {
            Self::LeftStickX => "left_x".into(),
            Self::LeftStickY => "left_y".into(),
            Self::LeftZ => "left_z".into(),
            Self::RightStickX => "right_x".into(),
            Self::RightStickY => "right_y".into(),
            Self::RightZ => "right_z".into(),
            Self::DPadX => "dpad_x".into(),
            Self::DPadY => "dpad_y".into(),
            Self::Raw(code) => format!("raw:{code}"),
        }
    }
}

/// One physical button, or one hat/POV direction. Hats arrive from
/// gilrs as dpad buttons on most devices and as dpad axes on some;
/// both spellings are assignable here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum ButtonId {
    South,
    East,
    North,
    West,
    C,
    Z,
    LeftTrigger,
    LeftTrigger2,
    RightTrigger,
    RightTrigger2,
    Select,
    Start,
    Mode,
    LeftThumb,
    RightThumb,
    HatUp,
    HatDown,
    HatLeft,
    HatRight,
    Raw(u32),
}

impl ButtonId {
    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "south" | "button0" => Self::South,
            "east" | "button1" => Self::East,
            "north" | "button2" => Self::North,
            "west" | "button3" => Self::West,
            "c" | "button4" => Self::C,
            "z" | "button5" => Self::Z,
            "left_trigger" | "button6" => Self::LeftTrigger,
            "left_trigger2" | "button7" => Self::LeftTrigger2,
            "right_trigger" | "button8" => Self::RightTrigger,
            "right_trigger2" | "button9" => Self::RightTrigger2,
            "select" | "button10" => Self::Select,
            "start" | "button11" => Self::Start,
            "mode" | "button12" => Self::Mode,
            "left_thumb" | "button13" => Self::LeftThumb,
            "right_thumb" | "button14" => Self::RightThumb,
            "hat_up" | "dpad_up" => Self::HatUp,
            "hat_down" | "dpad_down" => Self::HatDown,
            "hat_left" | "dpad_left" => Self::HatLeft,
            "hat_right" | "dpad_right" => Self::HatRight,
            _ => Self::Raw(text.strip_prefix("raw:")?.parse().ok()?),
        })
    }

    fn name(self) -> String {
        let name = match self {
            Self::South => "south",
            Self::East => "east",
            Self::North => "north",
            Self::West => "west",
            Self::C => "c",
            Self::Z => "z",
            Self::LeftTrigger => "left_trigger",
            Self::LeftTrigger2 => "left_trigger2",
            Self::RightTrigger => "right_trigger",
            Self::RightTrigger2 => "right_trigger2",
            Self::Select => "select",
            Self::Start => "start",
            Self::Mode => "mode",
            Self::LeftThumb => "left_thumb",
            Self::RightThumb => "right_thumb",
            Self::HatUp => "hat_up",
            Self::HatDown => "hat_down",
            Self::HatLeft => "hat_left",
            Self::HatRight => "hat_right",
            Self::Raw(code) => return format!("raw:{code}"),
        };
        name.into()
    }
}

/// A simulator axis a physical axis can drive. `collective` drives
/// the helicopter collective through AXIS_COLLECTIVE_SET; on a
/// fixed-wing aircraft the sim reports it unavailable once.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum AxisFunction {
    Aileron,
    Elevator,
    Rudder,
    Throttle,
    Throttle1,
    Throttle2,
    Throttle3,
    Throttle4,
    Mixture,
    Mixture1,
    Mixture2,
    Mixture3,
    Mixture4,
    Prop,
    Prop1,
    Prop2,
    Prop3,
    Prop4,
    ElevatorTrim,
    AileronTrim,
    RudderTrim,
    Flaps,
    Spoilers,
    LeftBrake,
    RightBrake,
    ReverseThrust,
    ReverseThrust1,
    ReverseThrust2,
    ReverseThrust3,
    ReverseThrust4,
    Collective,
}

impl AxisFunction {
    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "aileron" | "roll" => Self::Aileron,
            "elevator" | "pitch" => Self::Elevator,
            "rudder" | "yaw" => Self::Rudder,
            "throttle" => Self::Throttle,
            "throttle1" => Self::Throttle1,
            "throttle2" => Self::Throttle2,
            "throttle3" => Self::Throttle3,
            "throttle4" => Self::Throttle4,
            "mixture" => Self::Mixture,
            "mixture1" => Self::Mixture1,
            "mixture2" => Self::Mixture2,
            "mixture3" => Self::Mixture3,
            "mixture4" => Self::Mixture4,
            "prop" | "propeller" => Self::Prop,
            "prop1" => Self::Prop1,
            "prop2" => Self::Prop2,
            "prop3" => Self::Prop3,
            "prop4" => Self::Prop4,
            "elevator_trim" | "trim" => Self::ElevatorTrim,
            "aileron_trim" => Self::AileronTrim,
            "rudder_trim" => Self::RudderTrim,
            "flaps" => Self::Flaps,
            "spoilers" | "speedbrake" => Self::Spoilers,
            "left_brake" => Self::LeftBrake,
            "right_brake" => Self::RightBrake,
            "reverse_thrust" | "reverser" => Self::ReverseThrust,
            "reverse_thrust1" => Self::ReverseThrust1,
            "reverse_thrust2" => Self::ReverseThrust2,
            "reverse_thrust3" => Self::ReverseThrust3,
            "reverse_thrust4" => Self::ReverseThrust4,
            "collective" => Self::Collective,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Self::Aileron => "aileron",
            Self::Elevator => "elevator",
            Self::Rudder => "rudder",
            Self::Throttle => "throttle",
            Self::Throttle1 => "throttle1",
            Self::Throttle2 => "throttle2",
            Self::Throttle3 => "throttle3",
            Self::Throttle4 => "throttle4",
            Self::Mixture => "mixture",
            Self::Mixture1 => "mixture1",
            Self::Mixture2 => "mixture2",
            Self::Mixture3 => "mixture3",
            Self::Mixture4 => "mixture4",
            Self::Prop => "prop",
            Self::Prop1 => "prop1",
            Self::Prop2 => "prop2",
            Self::Prop3 => "prop3",
            Self::Prop4 => "prop4",
            Self::ElevatorTrim => "elevator_trim",
            Self::AileronTrim => "aileron_trim",
            Self::RudderTrim => "rudder_trim",
            Self::Flaps => "flaps",
            Self::Spoilers => "spoilers",
            Self::LeftBrake => "left_brake",
            Self::RightBrake => "right_brake",
            Self::ReverseThrust => "reverse_thrust",
            Self::ReverseThrust1 => "reverse_thrust1",
            Self::ReverseThrust2 => "reverse_thrust2",
            Self::ReverseThrust3 => "reverse_thrust3",
            Self::ReverseThrust4 => "reverse_thrust4",
            Self::Collective => "collective",
        }
    }

    /// Centred axes rest at 0 and span -1..1. Lever axes rest at one
    /// end and span 0..1 after shaping.
    fn centred(self) -> bool {
        matches!(
            self,
            Self::Aileron
                | Self::Elevator
                | Self::Rudder
                | Self::ElevatorTrim
                | Self::AileronTrim
                | Self::RudderTrim
        )
    }

    fn event(self) -> &'static str {
        match self {
            Self::Aileron => "AXIS_AILERONS_SET",
            Self::Elevator => "AXIS_ELEVATOR_SET",
            Self::Rudder => "AXIS_RUDDER_SET",
            Self::Throttle => "AXIS_THROTTLE_SET",
            Self::Collective => "AXIS_COLLECTIVE_SET",
            Self::Throttle1 => "AXIS_THROTTLE1_SET",
            Self::Throttle2 => "AXIS_THROTTLE2_SET",
            Self::Throttle3 => "AXIS_THROTTLE3_SET",
            Self::Throttle4 => "AXIS_THROTTLE4_SET",
            // AXIS_MIXTURE_SET only drives engine 1 in the sim, so
            // the all-engines lever uses MIXTURE_SET, whose value
            // scale is 0..16383 instead of -16383..16383.
            Self::Mixture => "MIXTURE_SET",
            Self::Mixture1 => "AXIS_MIXTURE1_SET",
            Self::Mixture2 => "AXIS_MIXTURE2_SET",
            Self::Mixture3 => "AXIS_MIXTURE3_SET",
            Self::Mixture4 => "AXIS_MIXTURE4_SET",
            Self::Prop => "PROP_PITCH_SET",
            Self::Prop1 => "AXIS_PROPELLER1_SET",
            Self::Prop2 => "AXIS_PROPELLER2_SET",
            Self::Prop3 => "AXIS_PROPELLER3_SET",
            Self::Prop4 => "AXIS_PROPELLER4_SET",
            Self::ElevatorTrim => "AXIS_ELEV_TRIM_SET",
            Self::AileronTrim => "AILERON_TRIM_SET",
            Self::RudderTrim => "RUDDER_TRIM_SET",
            Self::Flaps => "AXIS_FLAPS_SET",
            Self::Spoilers => "AXIS_SPOILER_SET",
            Self::LeftBrake => "AXIS_LEFT_BRAKE_SET",
            Self::RightBrake => "AXIS_RIGHT_BRAKE_SET",
            Self::ReverseThrust => "AXIS_THROTTLE_REVERSER_SET",
            Self::ReverseThrust1 => "AXIS_THROTTLE_REVERSER1_SET",
            Self::ReverseThrust2 => "AXIS_THROTTLE_REVERSER2_SET",
            Self::ReverseThrust3 => "AXIS_THROTTLE_REVERSER3_SET",
            Self::ReverseThrust4 => "AXIS_THROTTLE_REVERSER4_SET",
        }
    }

    /// Convert a shaped value to the event's numeric scale.
    fn event_value(self, shaped: f64) -> f64 {
        match self {
            Self::Mixture | Self::Prop => shaped.clamp(0.0, 1.0) * 16383.0,
            // Trim set events take 0..16383 for -100..100 percent,
            // unlike AXIS_ELEV_TRIM_SET which is centred.
            Self::AileronTrim | Self::RudderTrim => (shaped.clamp(-1.0, 1.0) + 1.0) * 8191.5,
            // Stick pulled toward the pilot is positive raw
            // axis; the FS elevator event is negative nose up.
            Self::Elevator => -shaped.clamp(-1.0, 1.0) * 16383.0,
            _ if self.centred() => shaped.clamp(-1.0, 1.0) * 16383.0,
            _ => (shaped.clamp(0.0, 1.0) * 2.0 - 1.0) * 16383.0,
        }
    }
}

/// A simulator action a button or hat direction can trigger.
/// Held actions (brakes, trim) repeat or stay on while held; the
/// rest fire once per press.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum ButtonFunction {
    Brakes,
    LeftBrake,
    RightBrake,
    ParkingBrake,
    GearToggle,
    GearUp,
    GearDown,
    FlapsIncr,
    FlapsDecr,
    FlapsUp,
    FlapsDown,
    SpoilersToggle,
    SpoilersArmToggle,
    ElevatorTrimUp,
    ElevatorTrimDown,
    AileronTrimLeft,
    AileronTrimRight,
    RudderTrimLeft,
    RudderTrimRight,
    ThrottleIncr,
    ThrottleDecr,
    ThrottleFull,
    ThrottleCut,
    MixtureRich,
    MixtureLean,
    PropHi,
    PropLo,
}

impl ButtonFunction {
    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "brakes" | "brake" => Self::Brakes,
            "left_brake" => Self::LeftBrake,
            "right_brake" => Self::RightBrake,
            "parking_brake" => Self::ParkingBrake,
            "gear_toggle" | "gear" => Self::GearToggle,
            "gear_up" => Self::GearUp,
            "gear_down" => Self::GearDown,
            "flaps_incr" | "flaps_down_step" => Self::FlapsIncr,
            "flaps_decr" | "flaps_up_step" => Self::FlapsDecr,
            "flaps_up" => Self::FlapsUp,
            "flaps_down" => Self::FlapsDown,
            "spoilers_toggle" | "spoilers" => Self::SpoilersToggle,
            "spoilers_arm_toggle" => Self::SpoilersArmToggle,
            "elevator_trim_up" | "trim_up" => Self::ElevatorTrimUp,
            "elevator_trim_down" | "trim_down" => Self::ElevatorTrimDown,
            "aileron_trim_left" => Self::AileronTrimLeft,
            "aileron_trim_right" => Self::AileronTrimRight,
            "rudder_trim_left" => Self::RudderTrimLeft,
            "rudder_trim_right" => Self::RudderTrimRight,
            "throttle_incr" => Self::ThrottleIncr,
            "throttle_decr" => Self::ThrottleDecr,
            "throttle_full" => Self::ThrottleFull,
            "throttle_cut" => Self::ThrottleCut,
            "mixture_rich" => Self::MixtureRich,
            "mixture_lean" => Self::MixtureLean,
            "prop_hi" => Self::PropHi,
            "prop_lo" => Self::PropLo,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Self::Brakes => "brakes",
            Self::LeftBrake => "left_brake",
            Self::RightBrake => "right_brake",
            Self::ParkingBrake => "parking_brake",
            Self::GearToggle => "gear_toggle",
            Self::GearUp => "gear_up",
            Self::GearDown => "gear_down",
            Self::FlapsIncr => "flaps_incr",
            Self::FlapsDecr => "flaps_decr",
            Self::FlapsUp => "flaps_up",
            Self::FlapsDown => "flaps_down",
            Self::SpoilersToggle => "spoilers_toggle",
            Self::SpoilersArmToggle => "spoilers_arm_toggle",
            Self::ElevatorTrimUp => "elevator_trim_up",
            Self::ElevatorTrimDown => "elevator_trim_down",
            Self::AileronTrimLeft => "aileron_trim_left",
            Self::AileronTrimRight => "aileron_trim_right",
            Self::RudderTrimLeft => "rudder_trim_left",
            Self::RudderTrimRight => "rudder_trim_right",
            Self::ThrottleIncr => "throttle_incr",
            Self::ThrottleDecr => "throttle_decr",
            Self::ThrottleFull => "throttle_full",
            Self::ThrottleCut => "throttle_cut",
            Self::MixtureRich => "mixture_rich",
            Self::MixtureLean => "mixture_lean",
            Self::PropHi => "prop_hi",
            Self::PropLo => "prop_lo",
        }
    }

    fn event(self) -> Option<&'static str> {
        Some(match self {
            Self::Brakes | Self::LeftBrake | Self::RightBrake => return None,
            Self::ParkingBrake => "PARKING_BRAKES",
            Self::GearToggle => "GEAR_TOGGLE",
            Self::GearUp => "GEAR_UP",
            Self::GearDown => "GEAR_DOWN",
            Self::FlapsIncr => "FLAPS_INCR",
            Self::FlapsDecr => "FLAPS_DECR",
            Self::FlapsUp => "FLAPS_UP",
            Self::FlapsDown => "FLAPS_DOWN",
            Self::SpoilersToggle => "SPOILERS_TOGGLE",
            Self::SpoilersArmToggle => "SPOILERS_ARM_TOGGLE",
            Self::ElevatorTrimUp => "ELEV_TRIM_UP",
            Self::ElevatorTrimDown => "ELEV_TRIM_DN",
            Self::AileronTrimLeft => "AILERON_TRIM_LEFT",
            Self::AileronTrimRight => "AILERON_TRIM_RIGHT",
            Self::RudderTrimLeft => "RUDDER_TRIM_LEFT",
            Self::RudderTrimRight => "RUDDER_TRIM_RIGHT",
            Self::ThrottleIncr => "THROTTLE_INCR",
            Self::ThrottleDecr => "THROTTLE_DECR",
            Self::ThrottleFull => "THROTTLE_FULL",
            Self::ThrottleCut => "THROTTLE_CUT",
            Self::MixtureRich => "MIXTURE_RICH",
            Self::MixtureLean => "MIXTURE_LEAN",
            Self::PropHi => "PROP_PITCH_HI",
            Self::PropLo => "PROP_PITCH_LO",
        })
    }

    /// Trim and throttle steps repeat while held, like a real trim
    /// switch. Everything else is one shot per press.
    fn repeats(self) -> bool {
        matches!(
            self,
            Self::ElevatorTrimUp
                | Self::ElevatorTrimDown
                | Self::AileronTrimLeft
                | Self::AileronTrimRight
                | Self::RudderTrimLeft
                | Self::RudderTrimRight
                | Self::ThrottleIncr
                | Self::ThrottleDecr
        )
    }
}

/// Calibration and response for one assigned axis. Raw device values
/// are nominally -1..1; `min`/`center`/`max` are the raw values at
/// full low, rest and full high, so a lever that only reports
/// -0.9..0.85 still reaches both ends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct AxisSettings {
    pub(super) min: f64,
    pub(super) center: f64,
    pub(super) max: f64,
    pub(super) deadzone: f64,
    /// 0 is linear, 1 is full expo (soft centre, full ends).
    pub(super) expo: f64,
    pub(super) sensitivity: f64,
    pub(super) reverse: bool,
}

impl AxisSettings {
    fn centred() -> Self {
        Self {
            min: -1.0,
            center: 0.0,
            max: 1.0,
            deadzone: 0.08,
            expo: 0.3,
            sensitivity: 1.0,
            reverse: false,
        }
    }

    fn lever() -> Self {
        Self {
            deadzone: 0.02,
            expo: 0.0,
            ..Self::centred()
        }
    }

    fn validate(&self) -> Result<(), String> {
        for (name, value) in [
            ("min", self.min),
            ("center", self.center),
            ("max", self.max),
            ("deadzone", self.deadzone),
            ("expo", self.expo),
            ("sensitivity", self.sensitivity),
        ] {
            if !value.is_finite() {
                return Err(format!("{name} must be a finite number"));
            }
        }
        if !(self.min < self.center && self.center < self.max) {
            return Err("calibration needs min < center < max".into());
        }
        if !(0.0..0.9).contains(&self.deadzone) {
            return Err("deadzone must be between 0 and 0.9".into());
        }
        if !(0.0..=1.0).contains(&self.expo) {
            return Err("expo must be between 0 and 1".into());
        }
        if !(0.1..=3.0).contains(&self.sensitivity) {
            return Err("sensitivity must be between 0.1 and 3".into());
        }
        Ok(())
    }

    /// Raw value to -1..1 around the calibrated centre.
    fn normalize(&self, raw: f64) -> f64 {
        if !raw.is_finite() {
            return 0.0;
        }
        let value = if raw >= self.center {
            (raw - self.center) / (self.max - self.center)
        } else {
            (raw - self.center) / (self.center - self.min)
        };
        value.clamp(-1.0, 1.0)
    }

    fn curve(&self, value: f64) -> f64 {
        let magnitude = value.abs();
        if magnitude <= self.deadzone {
            return 0.0;
        }
        let scaled = (magnitude - self.deadzone) / (1.0 - self.deadzone);
        let expo = scaled * (1.0 - self.expo + self.expo * scaled * scaled);
        (value.signum() * expo * self.sensitivity).clamp(-1.0, 1.0)
    }

    /// Shaped output: -1..1 for centred functions, 0..1 for levers.
    /// A lever's centre is its mid travel, so the full raw range
    /// maps across the lever instead of resting at half.
    pub(super) fn shape(&self, raw: f64, centred: bool) -> f64 {
        let normalized = self.normalize(raw);
        let value = if self.reverse {
            -normalized
        } else {
            normalized
        };
        if centred {
            self.curve(value)
        } else {
            // Deadzone only trims the ends of a lever, it must not
            // create a flat spot in the middle of the travel.
            let lever = (value + 1.0) / 2.0;
            let trimmed = ((lever - self.deadzone) / (1.0 - 2.0 * self.deadzone)).clamp(0.0, 1.0);
            let expo = trimmed * (1.0 - self.expo + self.expo * trimmed * trimmed);
            (expo * self.sensitivity).clamp(0.0, 1.0)
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct AxisBinding {
    pub(super) device: String,
    pub(super) axis: AxisId,
    pub(super) function: AxisFunction,
    pub(super) settings: AxisSettings,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ButtonBinding {
    pub(super) device: String,
    pub(super) button: ButtonId,
    pub(super) function: ButtonFunction,
}

/// One profile: the global default, or a per-aircraft override that
/// replaces individual bindings by function.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Profile {
    pub(super) axes: Vec<AxisBinding>,
    pub(super) buttons: Vec<ButtonBinding>,
}

impl Profile {
    /// Sensible generic layout, scoped by device role (see
    /// `device_role`) so a stick, pedals and a quadrant plugged in
    /// together do not fight over the same function: the stick or
    /// yoke drives aileron, elevator, twist/gamepad rudder and a
    /// throttle slider, pedals drive rudder and toe brakes, and a
    /// quadrant drives three throttle levers. Hardware varies, so
    /// pin bindings to a device name or USB id in the config when
    /// the generic layout does not match.
    pub(super) fn generic() -> Self {
        let axis = |device: &str, id, function, settings| AxisBinding {
            device: device.into(),
            axis: id,
            function,
            settings,
        };
        let centred = AxisSettings::centred();
        let lever = AxisSettings::lever();
        // Right stick Y and quadrant levers read -1 at full forward
        // on most hardware, hence reverse on the throttle defaults.
        let throttle = AxisSettings {
            reverse: true,
            ..lever
        };
        let button = |id, function| ButtonBinding {
            device: "*".into(),
            button: id,
            function,
        };
        Self {
            axes: vec![
                axis(
                    "role:stick",
                    AxisId::LeftStickX,
                    AxisFunction::Aileron,
                    centred,
                ),
                axis(
                    "role:stick",
                    AxisId::LeftStickY,
                    AxisFunction::Elevator,
                    centred,
                ),
                axis(
                    "role:stick",
                    AxisId::RightStickX,
                    AxisFunction::Rudder,
                    centred,
                ),
                axis("role:stick", AxisId::LeftZ, AxisFunction::Rudder, centred),
                axis(
                    "role:stick",
                    AxisId::RightStickY,
                    AxisFunction::Throttle,
                    throttle,
                ),
                axis(
                    "role:stick",
                    AxisId::RightZ,
                    AxisFunction::Throttle,
                    throttle,
                ),
                axis("role:pedals", AxisId::LeftZ, AxisFunction::Rudder, centred),
                axis(
                    "role:pedals",
                    AxisId::LeftStickX,
                    AxisFunction::LeftBrake,
                    lever,
                ),
                axis(
                    "role:pedals",
                    AxisId::LeftStickY,
                    AxisFunction::RightBrake,
                    lever,
                ),
                axis(
                    "role:quadrant",
                    AxisId::LeftStickX,
                    AxisFunction::Throttle1,
                    throttle,
                ),
                axis(
                    "role:quadrant",
                    AxisId::LeftStickY,
                    AxisFunction::Throttle2,
                    throttle,
                ),
                axis(
                    "role:quadrant",
                    AxisId::LeftZ,
                    AxisFunction::Throttle3,
                    throttle,
                ),
            ],
            buttons: vec![
                button(ButtonId::South, ButtonFunction::Brakes),
                button(ButtonId::East, ButtonFunction::GearToggle),
                button(ButtonId::North, ButtonFunction::FlapsIncr),
                button(ButtonId::West, ButtonFunction::FlapsDecr),
                button(ButtonId::Start, ButtonFunction::SpoilersToggle),
                button(ButtonId::HatUp, ButtonFunction::ElevatorTrimDown),
                button(ButtonId::HatDown, ButtonFunction::ElevatorTrimUp),
                button(ButtonId::HatLeft, ButtonFunction::RudderTrimLeft),
                button(ButtonId::HatRight, ButtonFunction::RudderTrimRight),
                button(ButtonId::LeftTrigger, ButtonFunction::LeftBrake),
                button(ButtonId::RightTrigger, ButtonFunction::RightBrake),
            ],
        }
    }

    /// Layer `over` on top: a binding for a function replaces the
    /// existing binding for that function on the same device scope,
    /// everything else is inherited.
    pub(super) fn merged(&self, over: &Profile) -> Profile {
        let mut profile = self.clone();
        for binding in &over.axes {
            profile
                .axes
                .retain(|old| !(old.function == binding.function && old.device == binding.device));
            profile.axes.push(binding.clone());
        }
        for binding in &over.buttons {
            profile
                .buttons
                .retain(|old| !(old.function == binding.function && old.device == binding.device));
            profile.buttons.push(binding.clone());
        }
        profile
    }

    fn to_config(&self, section: &str) -> String {
        let mut text = format!("[{section}]\n");
        for binding in &self.axes {
            let s = &binding.settings;
            text.push_str(&format!(
                "axis {} {} {} min={} center={} max={} deadzone={} expo={} sensitivity={} reverse={}\n",
                binding.device,
                binding.axis.name(),
                binding.function.name(),
                s.min,
                s.center,
                s.max,
                s.deadzone,
                s.expo,
                s.sensitivity,
                s.reverse,
            ));
        }
        for binding in &self.buttons {
            text.push_str(&format!(
                "button {} {} {}\n",
                binding.device,
                binding.button.name(),
                binding.function.name(),
            ));
        }
        text
    }
}

/// The whole controls file: a `[default]` profile plus one
/// `[aircraft:<title>]` section per aircraft title, matched
/// case-insensitively, plus `[aircraft:*]` for all aircraft.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Config {
    pub(super) default: Profile,
    pub(super) aircraft: Vec<(String, Profile)>,
}

impl Config {
    pub(super) fn generic() -> Self {
        Self {
            default: Profile::generic(),
            aircraft: Vec::new(),
        }
    }

    pub(super) fn profile_for(&self, aircraft_title: Option<&str>) -> Profile {
        let mut profile = self.default.clone();
        for (title, over) in &self.aircraft {
            if title == "*" {
                profile = profile.merged(over);
            }
        }
        if let Some(title) = aircraft_title {
            for (name, over) in &self.aircraft {
                if name.eq_ignore_ascii_case(title) {
                    profile = profile.merged(over);
                }
            }
        }
        profile
    }

    pub(super) fn to_config(&self) -> String {
        let mut text = String::from(
            "; openESP joystick, yoke, pedal and throttle profiles.\n\
             ; See CONTROLS.md for the format, defaults and device names.\n\n",
        );
        text.push_str(&self.default.to_config("default"));
        for (title, profile) in &self.aircraft {
            text.push('\n');
            text.push_str(&profile.to_config(&format!("aircraft:{title}")));
        }
        text
    }

    pub(super) fn parse(text: &str) -> Result<Self, String> {
        let mut config = Config::default();
        let mut section: Option<String> = None;
        for (index, line) in text.lines().enumerate() {
            let line_number = index + 1;
            let fail = |message: String| format!("line {line_number}: {message}");
            let line = line.split([';', '#']).next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                let name = name.trim();
                if name != "default" && !name.starts_with("aircraft:") {
                    return Err(fail(format!(
                        "unknown section [{name}], expected [default] or [aircraft:<title>]"
                    )));
                }
                section = Some(name.to_string());
                continue;
            }
            let Some(section) = &section else {
                return Err(fail("binding outside any section".into()));
            };
            let profile = if section == "default" {
                &mut config.default
            } else {
                let title = section["aircraft:".len()..].trim().to_string();
                if title.is_empty() {
                    return Err(fail("aircraft section needs a title".into()));
                }
                match config.aircraft.iter_mut().find(|(name, _)| *name == title) {
                    Some((_, profile)) => profile,
                    None => {
                        config.aircraft.push((title, Profile::default()));
                        &mut config.aircraft.last_mut().unwrap().1
                    }
                }
            };
            parse_binding(line, profile).map_err(fail)?;
        }
        Ok(config)
    }
}

fn parse_binding(line: &str, profile: &mut Profile) -> Result<(), String> {
    let mut parts = line.split_whitespace();
    let kind = parts.next().unwrap_or("");
    let device = parts
        .next()
        .ok_or("expected: axis <device> <axis> <function> [key=value ...]")?
        .to_string();
    let source = parts.next().ok_or("missing axis or button name")?;
    let function = parts.next().ok_or("missing function name")?;
    match kind {
        "axis" => {
            let axis = AxisId::parse(source)
                .ok_or_else(|| format!("unknown axis {source}, see CONTROLS.md"))?;
            let function = AxisFunction::parse(function)
                .ok_or_else(|| format!("unknown axis function {function}, see CONTROLS.md"))?;
            let mut settings = if function.centred() {
                AxisSettings::centred()
            } else {
                AxisSettings::lever()
            };
            for option in parts {
                let (key, value) = option
                    .split_once('=')
                    .ok_or_else(|| format!("expected key=value, got {option}"))?;
                let number = |value: &str| {
                    value
                        .parse::<f64>()
                        .map_err(|_| format!("{key} must be a number, got {value}"))
                };
                match key {
                    "min" => settings.min = number(value)?,
                    "center" => settings.center = number(value)?,
                    "max" => settings.max = number(value)?,
                    "deadzone" => settings.deadzone = number(value)?,
                    "expo" => settings.expo = number(value)?,
                    "sensitivity" => settings.sensitivity = number(value)?,
                    "reverse" => {
                        settings.reverse = match value {
                            "true" | "1" | "yes" => true,
                            "false" | "0" | "no" => false,
                            _ => return Err(format!("reverse must be true or false, got {value}")),
                        }
                    }
                    _ => return Err(format!("unknown axis option {key}")),
                }
            }
            settings.validate()?;
            profile.axes.push(AxisBinding {
                device,
                axis,
                function,
                settings,
            });
        }
        "button" | "hat" => {
            let button = ButtonId::parse(source)
                .ok_or_else(|| format!("unknown button {source}, see CONTROLS.md"))?;
            let function = ButtonFunction::parse(function)
                .ok_or_else(|| format!("unknown button function {function}, see CONTROLS.md"))?;
            if let Some(extra) = parts.next() {
                return Err(format!("unexpected {extra} after button binding"));
            }
            profile.buttons.push(ButtonBinding {
                device,
                button,
                function,
            });
        }
        _ => return Err(format!("expected axis or button, got {kind}")),
    }
    Ok(())
}

/// Does a binding's device selector match a connected device?
/// `*` matches all, `vid:pid` in hex matches USB ids, anything else
/// is a case-insensitive substring of the device name.
pub(super) fn device_matches(
    selector: &str,
    name: &str,
    vendor: Option<u16>,
    product: Option<u16>,
) -> bool {
    if selector == "*" {
        return true;
    }
    if let Some(role) = selector.strip_prefix("role:") {
        return device_role(name) == role;
    }
    if let Some((vid, pid)) = selector.split_once(':')
        && let (Ok(vid), Ok(pid)) = (u16::from_str_radix(vid, 16), u16::from_str_radix(pid, 16))
        && vid != 0
    {
        return vendor == Some(vid) && product == Some(pid);
    }
    name.to_lowercase().contains(&selector.to_lowercase())
}

/// Coarse device role from its name, for the generic profile.
/// Anything unrecognised is treated as a stick or gamepad.
pub(super) fn device_role(name: &str) -> &'static str {
    let name = name.to_lowercase();
    if name.contains("pedal") {
        "pedals"
    } else if name.contains("quadrant") || name.contains("throttle") {
        "quadrant"
    } else {
        "stick"
    }
}

/// One connected device at one poll, as the adapter reports it.
/// Axes the device does not report are absent, not zero.
#[derive(Clone, Debug, Default)]
pub(super) struct DeviceSnapshot {
    pub(super) name: String,
    pub(super) vendor: Option<u16>,
    pub(super) product: Option<u16>,
    pub(super) axes: HashMap<AxisId, f64>,
    pub(super) buttons: HashMap<ButtonId, bool>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Output {
    pub(super) events: Vec<(&'static str, f64)>,
    pub(super) left_brake: bool,
    pub(super) right_brake: bool,
}

const CHANGE: f64 = 0.002;
const REPEAT_SECONDS: f64 = 0.1;

/// Stateful mapper: remembers the last dispatched value per
/// function and button so idle axes do not spam events or fight
/// the keyboard, and lever axes do not snap on connect.
#[derive(Clone, Debug)]
pub(super) struct Mapper {
    profile: Profile,
    sent: HashMap<AxisFunction, f64>,
    pressed: HashMap<(String, ButtonId), bool>,
    repeat_in: HashMap<(String, ButtonId), f64>,
}

impl Mapper {
    pub(super) fn new(profile: Profile) -> Self {
        Self {
            profile,
            sent: HashMap::new(),
            pressed: HashMap::new(),
            repeat_in: HashMap::new(),
        }
    }

    pub(super) fn set_profile(&mut self, profile: Profile) {
        self.profile = profile;
        self.sent.clear();
        self.pressed.clear();
        self.repeat_in.clear();
    }

    pub(super) fn update(&mut self, devices: &[DeviceSnapshot], dt: f64) -> Output {
        let mut output = Output::default();
        for binding in &self.profile.axes {
            for device in devices {
                if !device_matches(&binding.device, &device.name, device.vendor, device.product) {
                    continue;
                }
                let Some(&raw) = device.axes.get(&binding.axis) else {
                    continue;
                };
                let shaped = binding.settings.shape(raw, binding.function.centred());
                let previous = self.sent.get(&binding.function).copied();
                let dispatch = match previous {
                    // First sight of a centred axis only counts when
                    // it is actually deflected, so a centred stick
                    // does not override the keyboard on connect. A
                    // lever at rest in the middle (a gamepad stick)
                    // must not snap the throttle either; a lever at
                    // either end is a real position, so that syncs.
                    // Either way the baseline is remembered, so the
                    // first real movement dispatches.
                    None if binding.function.centred() => shaped.abs() > CHANGE,
                    None => shaped <= CHANGE || shaped >= 1.0 - CHANGE,
                    Some(previous) => (shaped - previous).abs() > CHANGE,
                };
                if dispatch || previous.is_none() {
                    self.sent.insert(binding.function, shaped);
                }
                if dispatch {
                    output.events.push((
                        binding.function.event(),
                        binding.function.event_value(shaped),
                    ));
                }
            }
        }
        for binding in &self.profile.buttons {
            for device in devices {
                if !device_matches(&binding.device, &device.name, device.vendor, device.product) {
                    continue;
                }
                let held = device
                    .buttons
                    .get(&binding.button)
                    .copied()
                    .unwrap_or(false);
                match binding.function {
                    ButtonFunction::Brakes => {
                        output.left_brake |= held;
                        output.right_brake |= held;
                    }
                    ButtonFunction::LeftBrake => output.left_brake |= held,
                    ButtonFunction::RightBrake => output.right_brake |= held,
                    function => {
                        let key = (device.name.clone(), binding.button);
                        let was = self.pressed.get(&key).copied().unwrap_or(false);
                        if held && !was {
                            if let Some(event) = function.event() {
                                output.events.push((event, 0.0));
                            }
                            self.repeat_in.insert(key.clone(), REPEAT_SECONDS);
                        } else if held && function.repeats() {
                            let timer = self.repeat_in.entry(key.clone()).or_insert(REPEAT_SECONDS);
                            *timer -= dt.max(0.0);
                            if *timer <= 0.0 {
                                *timer = REPEAT_SECONDS;
                                if let Some(event) = function.event() {
                                    output.events.push((event, 0.0));
                                }
                            }
                        }
                        self.pressed.insert(key, held);
                    }
                }
            }
        }
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(name: &str, axes: &[(AxisId, f64)], buttons: &[(ButtonId, bool)]) -> DeviceSnapshot {
        DeviceSnapshot {
            name: name.into(),
            vendor: None,
            product: None,
            axes: axes.iter().copied().collect(),
            buttons: buttons.iter().copied().collect(),
        }
    }

    #[test]
    fn calibration_deadzone_expo_reverse_and_sensitivity() {
        let settings = AxisSettings {
            min: -0.9,
            center: 0.1,
            max: 0.85,
            deadzone: 0.1,
            expo: 0.0,
            sensitivity: 1.0,
            reverse: false,
        };
        assert_eq!(settings.shape(0.1, true), 0.0);
        assert_eq!(settings.shape(0.15, true), 0.0);
        assert!((settings.shape(0.85, true) - 1.0).abs() < 1e-9);
        assert!((settings.shape(-0.9, true) + 1.0).abs() < 1e-9);
        assert_eq!(settings.shape(5.0, true), 1.0);
        let reversed = AxisSettings {
            reverse: true,
            ..settings
        };
        assert!((reversed.shape(0.85, true) + 1.0).abs() < 1e-9);
        let expo = AxisSettings {
            expo: 1.0,
            deadzone: 0.0,
            min: -1.0,
            center: 0.0,
            max: 1.0,
            ..settings
        };
        assert!(expo.shape(0.5, true) < 0.2);
        assert!((expo.shape(1.0, true) - 1.0).abs() < 1e-9);
        let sensitive = AxisSettings {
            sensitivity: 2.0,
            expo: 0.0,
            deadzone: 0.0,
            min: -1.0,
            center: 0.0,
            max: 1.0,
            ..settings
        };
        assert_eq!(sensitive.shape(0.25, true), 0.5);
        assert_eq!(sensitive.shape(0.75, true), 1.0);
    }

    #[test]
    fn lever_shaping_spans_full_travel_without_centre_flat_spot() {
        let lever = AxisSettings {
            reverse: true,
            ..AxisSettings::lever()
        };
        assert!((lever.shape(-1.0, false) - 1.0).abs() < 1e-9);
        assert_eq!(lever.shape(1.0, false), 0.0);
        assert!((lever.shape(0.0, false) - 0.5).abs() < 0.03);
        assert!(lever.shape(0.1, false) < lever.shape(0.0, false));
    }

    #[test]
    fn config_parses_profiles_and_round_trips() {
        let text = "\
; comment
[default]
axis * left_x aileron deadzone=0.05 expo=0.4
axis 046d:c215 left_z rudder min=-0.9 center=0.02 max=0.9 reverse=true
axis * right_z throttle1
axis * raw:7 mixture1
button * hat_up elevator_trim_down
button * raw:31 gear_toggle
[aircraft:Cessna Skyhawk]
axis * right_z throttle
button * south parking_brake
";
        let config = Config::parse(text).unwrap();
        assert_eq!(config.default.axes.len(), 4);
        assert_eq!(config.default.buttons.len(), 2);
        let cessna = config.profile_for(Some("cessna skyhawk"));
        // The aircraft throttle binding replaces nothing in default
        // (different function), the parking brake is added.
        assert_eq!(cessna.axes.len(), 5);
        assert_eq!(cessna.buttons.len(), 3);
        let other = config.profile_for(Some("Boeing 737"));
        assert_eq!(other.axes.len(), 4);
        let reparsed = Config::parse(&config.to_config()).unwrap();
        assert_eq!(reparsed, config);
    }

    #[test]
    fn config_rejects_bad_lines_with_line_numbers() {
        for (text, needle) in [
            ("axis * left_x aileron\n", "line 1"),
            ("[default]\naxis * nope aileron\n", "unknown axis"),
            ("[default]\naxis * left_x nope\n", "unknown axis function"),
            ("[default]\naxis * left_x aileron deadzone=2\n", "deadzone"),
            (
                "[default]\naxis * left_x aileron min=0.5 center=0 max=1\n",
                "min < center",
            ),
            (
                "[default]\nbutton * south nope\n",
                "unknown button function",
            ),
            ("[bogus]\n", "unknown section"),
        ] {
            let error = Config::parse(text).unwrap_err();
            assert!(error.contains(needle), "{error} should contain {needle}");
        }
    }

    #[test]
    fn generic_profile_round_trips_through_config() {
        let config = Config::generic();
        assert_eq!(Config::parse(&config.to_config()).unwrap(), config);
    }

    #[test]
    fn device_selectors_match_name_and_usb_ids() {
        assert!(device_matches("*", "anything", None, None));
        assert!(device_matches(
            "pedals",
            "Saitek Pro Flight Rudder Pedals",
            None,
            None
        ));
        assert!(!device_matches(
            "pedals",
            "Thrustmaster T.16000M",
            None,
            None
        ));
        assert!(device_matches("046d:c215", "x", Some(0x046d), Some(0xc215)));
        assert!(!device_matches(
            "046d:c215",
            "x",
            Some(0x046d),
            Some(0xc216)
        ));
    }

    #[test]
    fn stick_pedals_and_quadrant_drive_together() {
        let config = Config::parse(
            "\
[default]
axis stick left_x aileron
axis stick left_y elevator
axis pedals left_z rudder
axis pedals left_x left_brake
axis pedals right_x right_brake
axis quadrant right_z throttle1 reverse=true
axis quadrant left_z throttle2 reverse=true
axis quadrant raw:9 mixture reverse=true
axis quadrant raw:10 prop reverse=true
axis quadrant raw:11 spoilers
axis quadrant raw:12 flaps
button stick hat_down elevator_trim_up
button stick east gear_toggle
",
        )
        .unwrap();
        let mut mapper = Mapper::new(config.profile_for(None));
        let devices = vec![
            device(
                "stick",
                &[(AxisId::LeftStickX, 1.0), (AxisId::LeftStickY, 1.0)],
                &[(ButtonId::HatDown, true), (ButtonId::East, true)],
            ),
            device(
                "pedals",
                &[
                    (AxisId::LeftZ, -1.0),
                    (AxisId::LeftStickX, 1.0),
                    (AxisId::RightStickX, -1.0),
                ],
                &[],
            ),
            device(
                "quadrant",
                &[
                    (AxisId::RightZ, -1.0),
                    (AxisId::LeftZ, 1.0),
                    (AxisId::Raw(9), -1.0),
                    (AxisId::Raw(10), -1.0),
                    (AxisId::Raw(11), 1.0),
                    (AxisId::Raw(12), 1.0),
                ],
                &[],
            ),
        ];
        let output = mapper.update(&devices, 0.016);
        let value = |name: &str| {
            output
                .events
                .iter()
                .find(|(event, _)| *event == name)
                .map(|(_, value)| *value)
        };
        assert_eq!(value("AXIS_AILERONS_SET"), Some(16383.0));
        assert_eq!(value("AXIS_ELEVATOR_SET"), Some(-16383.0));
        assert_eq!(value("AXIS_RUDDER_SET"), Some(-16383.0));
        assert_eq!(value("AXIS_LEFT_BRAKE_SET"), Some(16383.0));
        assert_eq!(value("AXIS_RIGHT_BRAKE_SET"), Some(-16383.0));
        assert_eq!(value("AXIS_THROTTLE1_SET"), Some(16383.0));
        assert_eq!(value("AXIS_THROTTLE2_SET"), Some(-16383.0));
        assert_eq!(value("MIXTURE_SET"), Some(16383.0));
        assert_eq!(value("PROP_PITCH_SET"), Some(16383.0));
        assert_eq!(value("AXIS_SPOILER_SET"), Some(16383.0));
        assert_eq!(value("AXIS_FLAPS_SET"), Some(16383.0));
        assert_eq!(value("ELEV_TRIM_UP"), Some(0.0));
        assert_eq!(value("GEAR_TOGGLE"), Some(0.0));
        // Held gear does not refire, held trim repeats after 0.1 s.
        let output = mapper.update(&devices, 0.05);
        assert!(output.events.is_empty(), "{:?}", output.events);
        let output = mapper.update(&devices, 0.06);
        assert_eq!(output.events, vec![("ELEV_TRIM_UP", 0.0)]);
    }

    #[test]
    fn idle_centred_axes_do_not_dispatch_and_brakes_are_held() {
        let mut mapper = Mapper::new(Profile::generic());
        let pad = device(
            "pad",
            &[
                (AxisId::LeftStickX, 0.0),
                (AxisId::LeftStickY, 0.0),
                (AxisId::RightStickX, 0.0),
                (AxisId::RightStickY, 1.0),
            ],
            &[(ButtonId::South, true), (ButtonId::LeftTrigger, false)],
        );
        let output = mapper.update(&[pad], 0.016);
        // Only the throttle lever arms, at idle.
        assert_eq!(output.events, vec![("AXIS_THROTTLE_SET", -16383.0)]);
        assert!(output.left_brake && output.right_brake);
    }

    #[test]
    fn generic_roles_keep_pedals_and_quadrant_off_the_stick_axes() {
        let mut mapper = Mapper::new(Profile::generic());
        let devices = vec![
            device(
                "Thrustmaster T.16000M",
                &[(AxisId::LeftStickX, 1.0), (AxisId::LeftStickY, 0.0)],
                &[],
            ),
            device(
                "Saitek Pro Flight Rudder Pedals",
                &[
                    (AxisId::LeftZ, 1.0),
                    (AxisId::LeftStickX, -1.0),
                    (AxisId::LeftStickY, -1.0),
                ],
                &[],
            ),
            device(
                "Saitek Pro Flight Throttle Quadrant",
                &[
                    (AxisId::LeftStickX, -1.0),
                    (AxisId::LeftStickY, 1.0),
                    (AxisId::LeftZ, 1.0),
                ],
                &[],
            ),
        ];
        let output = mapper.update(&devices, 0.016);
        let names: Vec<_> = output.events.iter().map(|(name, _)| *name).collect();
        assert!(names.contains(&"AXIS_AILERONS_SET"), "{names:?}");
        assert!(names.contains(&"AXIS_RUDDER_SET"), "{names:?}");
        assert!(names.contains(&"AXIS_THROTTLE1_SET"), "{names:?}");
        // Pedal toe brakes at rest and quadrant levers 2 and 3 at
        // idle dispatch their low end; nothing drives elevator.
        assert!(!names.contains(&"AXIS_ELEVATOR_SET"), "{names:?}");
    }

    #[test]
    fn mid_travel_lever_does_not_snap_on_connect() {
        let mut mapper = Mapper::new(Profile::generic());
        let pad = device("pad", &[(AxisId::RightStickY, 0.0)], &[]);
        assert!(mapper.update(&[pad], 0.016).events.is_empty());
        let pad = device("pad", &[(AxisId::RightStickY, -1.0)], &[]);
        assert_eq!(
            mapper.update(&[pad], 0.016).events,
            vec![("AXIS_THROTTLE_SET", 16383.0)]
        );
    }

    #[test]
    fn trim_and_reverser_event_scales() {
        assert_eq!(AxisFunction::ElevatorTrim.event_value(1.0), 16383.0);
        assert_eq!(AxisFunction::AileronTrim.event_value(0.0), 8191.5);
        assert_eq!(AxisFunction::AileronTrim.event_value(-1.0), 0.0);
        assert_eq!(AxisFunction::ReverseThrust.event_value(1.0), 16383.0);
        assert_eq!(AxisFunction::ReverseThrust.event_value(0.0), -16383.0);
        assert_eq!(AxisFunction::Collective.event(), "AXIS_COLLECTIVE_SET");
    }
}
