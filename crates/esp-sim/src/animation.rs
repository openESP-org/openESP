use anyhow::{Context, Result};
use esp_assets::gauge::MouseEvent;
use esp_assets::{
    Model,
    animation::{Source, Track},
};
use esp_script::{Error, Host, Program, Reference, Value};
use glam::{Mat4, Quat, Vec3, Vec4};
use petgraph::{algo::toposort, graphmap::DiGraphMap};
use std::collections::{HashMap, HashSet};

enum Driver {
    Sim {
        reference: Reference,
        scale: f64,
        bias: f64,
    },
    Code(Program),
}

struct Parameter {
    driver: Option<Driver>,
    lag: Option<f64>,
    value: Option<f64>,
    fallback: Option<f64>,
    label: String,
    degraded: &'static str,
    reported: bool,
    failure: Option<String>,
    locals: HashMap<String, Value>,
    delta_value: f64,
}

impl Parameter {
    /// A parameter that fails to build degrades on its own: the
    /// diagnostic is returned for one-time logging and evaluation
    /// holds the fallback instead of failing the whole model.
    fn new(
        source: Option<&Source>,
        label: String,
        fallback: Option<f64>,
        degraded: &'static str,
    ) -> (Self, Option<String>) {
        match Self::build(source) {
            Ok((driver, lag)) => (
                Self {
                    driver,
                    lag,
                    value: None,
                    fallback,
                    label,
                    degraded,
                    reported: false,
                    failure: None,
                    locals: HashMap::new(),
                    delta_value: 0.0,
                },
                None,
            ),
            Err(error) => (
                Self {
                    driver: None,
                    lag: None,
                    value: fallback,
                    fallback,
                    label: label.clone(),
                    degraded,
                    reported: true,
                    failure: None,
                    locals: HashMap::new(),
                    delta_value: 0.0,
                },
                Some(format!("{label} disabled: {error}; {degraded}")),
            ),
        }
    }

    fn build(source: Option<&Source>) -> Result<(Option<Driver>, Option<f64>)> {
        let (driver, lag) = match source {
            Some(Source::Unavailable(error)) => {
                anyhow::bail!("parameter unreadable: {error}")
            }
            Some(Source::Code { expression, lag }) => {
                (Some(Driver::Code(Program::compile(expression)?)), *lag)
            }
            Some(Source::Sim(definition)) => {
                let fields: Vec<_> = definition.split('#').collect();
                anyhow::ensure!(
                    (2..=5).contains(&fields.len()),
                    "unsupported simulation parameter {definition}"
                );
                let number = |index: usize, default: f64| -> Result<f64> {
                    let value = fields
                        .get(index)
                        .filter(|s| !s.is_empty())
                        .map(|s| s.parse::<f64>())
                        .transpose()?
                        .unwrap_or(default);
                    anyhow::ensure!(value.is_finite(), "non-finite simulation parameter");
                    Ok(value)
                };
                let lag = fields.get(4).map(|_| number(4, 0.0)).transpose()?;
                (
                    Some(Driver::Sim {
                        reference: Reference::new('A', fields[0], Some(fields[1])),
                        scale: number(2, 1.0)?,
                        bias: number(3, 0.0)?,
                    }),
                    lag,
                )
            }
            None => (None, None),
        };
        if let Some(lag) = lag {
            anyhow::ensure!(lag >= 0.0, "negative animation lag");
        }
        Ok((driver, lag))
    }

    fn evaluate(
        &mut self,
        host: &mut impl Host,
        dt: f64,
        elapsed: f64,
        pending: &mut Vec<Action>,
    ) -> Result<Option<f64>> {
        let target = match &self.driver {
            Some(Driver::Sim {
                reference,
                scale,
                bias,
            }) => {
                let mut behavior = BehaviorHost {
                    inner: host,
                    locals: &mut self.locals,
                    pending,
                    dt,
                    elapsed,
                    mouse_event: None,
                };
                behavior.read(reference)?.number()? * scale + bias
            }
            Some(Driver::Code(program)) => {
                let mut behavior = BehaviorHost {
                    inner: host,
                    locals: &mut self.locals,
                    pending,
                    dt,
                    elapsed,
                    mouse_event: None,
                };
                program
                    .evaluate(&mut behavior)?
                    .context("animation expression has no result")?
                    .number()?
            }
            None => return Ok(self.value),
        };
        anyhow::ensure!(target.is_finite(), "non-finite animation target");
        let value = match (self.value, self.lag) {
            (Some(previous), Some(lag)) if lag > 0.0 => {
                previous + (target - previous).clamp(-lag * dt, lag * dt)
            }
            _ => target,
        };
        self.value = Some(value);
        Ok(Some(value))
    }

    fn evaluate_or_report(
        &mut self,
        host: &mut impl Host,
        dt: f64,
        elapsed: f64,
        pending: &mut Vec<Action>,
        diagnostics: &mut Vec<String>,
    ) -> Option<f64> {
        if let Some(failure) = self.failure.take() {
            diagnostics.push(failure);
        }
        match self.evaluate(host, dt, elapsed, pending) {
            Ok(value) => value,
            Err(error) => {
                if !self.reported {
                    diagnostics.push(format!("{}: {error}; {}", self.label, self.degraded));
                    self.reported = true;
                }
                if self.value.is_none() {
                    self.value = self.fallback;
                }
                self.value
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InputOp {
    Set,
    Inc,
    Dec,
}

enum Action {
    Input {
        name: String,
        op: InputOp,
        value: Value,
    },
    Event {
        name: String,
        value: Value,
    },
}

/// Host wrapper for behavior RPN. O variables are scoped to the
/// owning parameter, update, input event or mouse callback. B and
/// H writes queue as actions so input-event code runs after the
/// current evaluation instead of recursing into it. Unknown A
/// variables read as zero or empty text: behavior code probes
/// optional systems that may not exist in this simulator.
struct BehaviorHost<'a, H: Host> {
    inner: &'a mut H,
    locals: &'a mut HashMap<String, Value>,
    pending: &'a mut Vec<Action>,
    dt: f64,
    elapsed: f64,
    mouse_event: Option<&'a str>,
}

impl<H: Host> BehaviorHost<'_, H> {
    fn default_value(reference: &Reference) -> Value {
        if reference.unit.as_deref() == Some("string") {
            Value::Text(String::new())
        } else {
            Value::Number(0.0)
        }
    }
}

impl<H: Host> Host for BehaviorHost<'_, H> {
    fn read(&mut self, reference: &Reference) -> Result<Value, Error> {
        match reference.category {
            'O' => Ok(self
                .locals
                .get(&reference.name)
                .cloned()
                .unwrap_or_else(|| Self::default_value(reference))),
            'E' => Ok(Value::Number(if reference.name.contains("TIME") {
                self.elapsed
            } else {
                0.0
            })),
            'M' => Ok(if reference.name == "EVENT" {
                Value::Text(self.mouse_event.unwrap_or_default().to_string())
            } else {
                Value::Number(0.0)
            }),
            'A' if reference.name == "ANIMATION DELTA TIME" => Ok(Value::Number(self.dt)),
            _ => Ok(self
                .inner
                .read(reference)
                .unwrap_or_else(|_| Self::default_value(reference))),
        }
    }

    fn write(&mut self, reference: &Reference, value: Value) -> Result<(), Error> {
        match reference.category {
            'O' => {
                self.locals.insert(reference.name.clone(), value);
                Ok(())
            }
            'B' => {
                let upper = reference.name.to_ascii_uppercase();
                let (name, op) = if let Some(name) = upper.strip_suffix("_SET") {
                    (name.to_string(), InputOp::Set)
                } else if let Some(name) = upper.strip_suffix("_INC") {
                    (name.to_string(), InputOp::Inc)
                } else if let Some(name) = upper.strip_suffix("_DEC") {
                    (name.to_string(), InputOp::Dec)
                } else {
                    (upper, InputOp::Set)
                };
                let _ = self.inner.write(
                    &Reference::new('B', &name, reference.unit.as_deref()),
                    value.clone(),
                );
                self.pending.push(Action::Input { name, op, value });
                Ok(())
            }
            'H' => {
                let _ = self.inner.write(reference, value.clone());
                self.pending.push(Action::Event {
                    name: reference.name.clone(),
                    value,
                });
                Ok(())
            }
            'E' | 'M' | 'I' => Ok(()),
            _ => {
                let _ = self.inner.write(reference, value);
                Ok(())
            }
        }
    }
}

struct Script {
    program: Option<Program>,
    label: String,
    reported: bool,
}

impl Script {
    fn compile(code: Option<&str>, label: String, diagnostics: &mut Vec<String>) -> Self {
        let program = code.and_then(|code| match Program::compile(code) {
            Ok(program) => Some(program),
            Err(error) => {
                diagnostics.push(format!("{label} disabled: {error}"));
                None
            }
        });
        Self {
            program,
            label,
            reported: false,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn run(
        &mut self,
        host: &mut impl Host,
        locals: &mut HashMap<String, Value>,
        pending: &mut Vec<Action>,
        dt: f64,
        elapsed: f64,
        parameters: &[Value],
        mouse_event: Option<&str>,
        diagnostics: &mut Vec<String>,
    ) -> Option<Value> {
        let program = self.program.as_ref()?;
        let mut behavior = BehaviorHost {
            inner: host,
            locals,
            pending,
            dt,
            elapsed,
            mouse_event,
        };
        match program.evaluate_with_parameters(&mut behavior, parameters) {
            Ok(value) => value,
            Err(error) => {
                if !self.reported {
                    diagnostics.push(format!("{}: {error}", self.label));
                    self.reported = true;
                }
                None
            }
        }
    }
}

struct UpdateState {
    script: Script,
    locals: HashMap<String, Value>,
    once: bool,
    frequency_hz: Option<f64>,
    next_run: f64,
}

struct InputState {
    name: String,
    value: Script,
    set: Script,
    inc: Script,
    dec: Script,
    init: Script,
    locals: HashMap<String, Value>,
}

struct MouseState {
    callbacks: Vec<(String, Script, HashMap<String, Value>)>,
}

pub struct ModelState {
    pub transforms: Vec<Mat4>,
    pub visible: Vec<bool>,
    pub diagnostics: Vec<String>,
    parameters: Vec<Parameter>,
    conditions: Vec<Parameter>,
    order: Vec<usize>,
    track_animations: HashMap<usize, Vec<usize>>,
    reported_kinds: HashSet<(usize, u32)>,
    elapsed: f64,
    updates: Vec<UpdateState>,
    inputs: Vec<InputState>,
    mouse: Vec<MouseState>,
    started: bool,
}

impl ModelState {
    pub fn new(model: &Model) -> Result<Self> {
        let mut graph = DiGraphMap::<usize, ()>::new();
        for (index, node) in model.nodes.iter().enumerate() {
            graph.add_node(index);
            if let Some(parent) = node.parent {
                anyhow::ensure!(parent < model.nodes.len(), "invalid parent");
                graph.add_edge(parent, index, ());
            }
        }
        let order =
            toposort(&graph, None).map_err(|_| anyhow::anyhow!("cyclic model hierarchy"))?;
        let mut track_animations: HashMap<usize, Vec<usize>> = HashMap::new();
        for (index, animation) in model.animations.iter().enumerate() {
            for track in &animation.tracks {
                let animations = track_animations.entry(track.id as usize).or_default();
                if animations.last() != Some(&index) {
                    animations.push(index);
                }
            }
        }
        let mut diagnostics = Vec::new();
        if !model.compat.unknown_sections.is_empty() {
            let sections: Vec<String> = model
                .compat
                .unknown_sections
                .iter()
                .map(|id| String::from_utf8_lossy(id).into_owned())
                .collect();
            diagnostics.push(format!(
                "{} undecoded MDL section(s) preserved but not consumed ({}); model loads without them",
                sections.len(),
                sections.join(", ")
            ));
        }
        let parameters = model
            .animations
            .iter()
            .enumerate()
            .map(|(index, a)| {
                let (parameter, diagnostic) = Parameter::new(
                    a.source.as_ref(),
                    if a.name.is_empty() {
                        format!("model animation {index} ({})", a.kind)
                    } else {
                        format!("model animation {index} {} ({})", a.name, a.kind)
                    },
                    Some(0.0),
                    "holding frame 0 or the last good value; other animations continue",
                );
                diagnostics.extend(diagnostic);
                parameter
            })
            .collect::<Vec<_>>();
        let conditions = model
            .visibility
            .iter()
            .enumerate()
            .map(|(index, v)| {
                let (parameter, diagnostic) = Parameter::new(
                    v.source.as_ref(),
                    format!("model visibility {index}"),
                    None,
                    "using the default visibility; other animations continue",
                );
                diagnostics.extend(diagnostic);
                parameter
            })
            .collect::<Vec<_>>();
        let invalid_animation = model
            .nodes
            .iter()
            .filter(|node| {
                node.animation
                    .is_some_and(|index| !track_animations.contains_key(&index))
            })
            .count();
        if invalid_animation > 0 {
            diagnostics.push(format!(
                "{invalid_animation} model node(s) link to a missing animation; retaining their bind poses"
            ));
        }
        let invalid_visibility = model
            .nodes
            .iter()
            .filter(|node| {
                node.visibility
                    .is_some_and(|index| index >= conditions.len())
            })
            .count();
        if invalid_visibility > 0 {
            diagnostics.push(format!(
                "{invalid_visibility} model node(s) link to a missing visibility condition; showing them"
            ));
        }
        diagnostics.extend(model.behavior_diagnostics.iter().cloned());
        let updates = model
            .updates
            .iter()
            .enumerate()
            .map(|(index, update)| UpdateState {
                script: Script::compile(
                    Some(&update.expression),
                    format!("behavior update {index} ({})", update.label),
                    &mut diagnostics,
                ),
                locals: HashMap::new(),
                once: update.once,
                frequency_hz: update.frequency_hz,
                next_run: 0.0,
            })
            .collect();
        let inputs = model
            .input_events
            .iter()
            .map(|event| InputState {
                name: event.name.clone(),
                value: Script::compile(
                    event.value_code.as_deref(),
                    format!("input event {} value", event.name),
                    &mut diagnostics,
                ),
                set: Script::compile(
                    event.set_code.as_deref(),
                    format!("input event {} set", event.name),
                    &mut diagnostics,
                ),
                inc: Script::compile(
                    event.inc_code.as_deref(),
                    format!("input event {} inc", event.name),
                    &mut diagnostics,
                ),
                dec: Script::compile(
                    event.dec_code.as_deref(),
                    format!("input event {} dec", event.name),
                    &mut diagnostics,
                ),
                init: Script::compile(
                    event.init_code.as_deref(),
                    format!("input event {} init", event.name),
                    &mut diagnostics,
                ),
                locals: HashMap::new(),
            })
            .collect();
        let mouse = model
            .mouse_rectangles
            .iter()
            .enumerate()
            .map(|(index, rectangle)| MouseState {
                callbacks: rectangle
                    .callbacks
                    .iter()
                    .map(|(event, code)| {
                        (
                            event.clone(),
                            Script::compile(
                                Some(code),
                                format!("mouse rectangle {index} {event}"),
                                &mut diagnostics,
                            ),
                            HashMap::new(),
                        )
                    })
                    .collect(),
            })
            .collect();
        Ok(Self {
            transforms: model.transforms()?,
            visible: vec![true; model.nodes.len()],
            diagnostics,
            parameters,
            conditions,
            order,
            track_animations,
            reported_kinds: HashSet::new(),
            elapsed: 0.0,
            updates,
            inputs,
            mouse,
            started: false,
        })
    }

    fn execute_pending(&mut self, host: &mut impl Host, dt: f64, pending: &mut Vec<Action>) {
        // Bounded: input code can write B and H variables that
        // queue more actions.
        for _ in 0..64 {
            if pending.is_empty() {
                break;
            }
            let actions = std::mem::take(pending);
            for action in actions {
                match action {
                    Action::Input { name, op, value } => {
                        if let Some(input) = self
                            .inputs
                            .iter_mut()
                            .find(|input| input.name.eq_ignore_ascii_case(&name))
                        {
                            let script = match op {
                                InputOp::Set => &mut input.set,
                                InputOp::Inc => &mut input.inc,
                                InputOp::Dec => &mut input.dec,
                            };
                            script.run(
                                host,
                                &mut input.locals,
                                pending,
                                dt,
                                self.elapsed,
                                &[value],
                                None,
                                &mut self.diagnostics,
                            );
                        }
                    }
                    Action::Event { name, value } => {
                        // An H event naming a published input event
                        // runs its set code; other H events are
                        // already stored for gauges and clients.
                        if let Some(input) = self
                            .inputs
                            .iter_mut()
                            .find(|input| input.name.eq_ignore_ascii_case(&name))
                        {
                            input.set.run(
                                host,
                                &mut input.locals,
                                pending,
                                dt,
                                self.elapsed,
                                &[value],
                                None,
                                &mut self.diagnostics,
                            );
                        }
                    }
                }
            }
        }
        pending.clear();
    }

    /// Published input event names, for SimConnect enumeration.
    pub fn input_event_names(&self) -> Vec<String> {
        self.inputs.iter().map(|input| input.name.clone()).collect()
    }

    /// Set a published input event by name, as a B variable write.
    pub fn dispatch_input(&mut self, name: &str, value: Value, host: &mut impl Host) -> bool {
        if !self
            .inputs
            .iter()
            .any(|input| input.name.eq_ignore_ascii_case(name))
        {
            return false;
        }
        let mut pending = vec![Action::Input {
            name: name.to_string(),
            op: InputOp::Set,
            value,
        }];
        self.execute_pending(host, 0.0, &mut pending);
        true
    }

    /// Run behavior mouse callbacks for a rectangle. Returns true
    /// when a callback handled the event.
    pub fn dispatch_mouse(
        &mut self,
        rectangle: usize,
        event: MouseEvent,
        host: &mut impl Host,
    ) -> bool {
        let (name, m_event) = match event {
            MouseEvent::LeftSingle => ("LEFT_SINGLE", "LeftSingle"),
            MouseEvent::LeftRelease => ("LEFT_RELEASE", "LeftRelease"),
            MouseEvent::LeftDrag => ("LEFT_DRAG", "LeftDrag"),
            MouseEvent::DownRepeat => ("LEFT_SINGLE", "LeftSingle"),
            MouseEvent::WheelUp => ("WHEEL_UP", "WheelUp"),
            MouseEvent::WheelDown => ("WHEEL_DOWN", "WheelDown"),
            MouseEvent::RightSingle => ("RIGHT_SINGLE", "RightSingle"),
            MouseEvent::RightRelease => ("RIGHT_RELEASE", "RightRelease"),
            MouseEvent::RightDrag => ("RIGHT_DRAG", "RightDrag"),
        };
        let Some(mouse) = self.mouse.get_mut(rectangle) else {
            return false;
        };
        let mut pending = Vec::new();
        let mut handled = false;
        for (callback_event, script, locals) in &mut mouse.callbacks {
            if callback_event.eq_ignore_ascii_case(name)
                || callback_event.eq_ignore_ascii_case("CALLBACK")
            {
                script.run(
                    host,
                    locals,
                    &mut pending,
                    0.0,
                    self.elapsed,
                    &[],
                    Some(m_event),
                    &mut self.diagnostics,
                );
                handled = true;
            }
        }
        if handled {
            self.execute_pending(host, 0.0, &mut pending);
        }
        handled
    }

    pub fn update(&mut self, model: &Model, host: &mut impl Host, dt: f64) -> Result<()> {
        anyhow::ensure!(dt.is_finite() && dt >= 0.0, "invalid animation timestep");
        self.elapsed += dt;
        let mut pending = Vec::new();
        let first = !self.started;
        if first {
            self.started = true;
            for input in &mut self.inputs {
                input.init.run(
                    host,
                    &mut input.locals,
                    &mut pending,
                    dt,
                    self.elapsed,
                    &[],
                    None,
                    &mut self.diagnostics,
                );
            }
            self.execute_pending(host, dt, &mut pending);
        }
        for update in &mut self.updates {
            let due = if update.once {
                first
            } else if let Some(frequency) = update.frequency_hz.filter(|f| *f > 0.0) {
                if self.elapsed >= update.next_run {
                    update.next_run = self.elapsed + 1.0 / frequency;
                    true
                } else {
                    false
                }
            } else {
                true
            };
            if due {
                update.script.run(
                    host,
                    &mut update.locals,
                    &mut pending,
                    dt,
                    self.elapsed,
                    &[],
                    None,
                    &mut self.diagnostics,
                );
            }
        }
        self.execute_pending(host, dt, &mut pending);
        // Publish B values before parameters read them.
        for input in &mut self.inputs {
            if input.value.program.is_some()
                && let Some(value) = input.value.run(
                    host,
                    &mut input.locals,
                    &mut pending,
                    dt,
                    self.elapsed,
                    &[],
                    None,
                    &mut self.diagnostics,
                )
            {
                let _ = host.write(&Reference::new('B', &input.name, None), value);
            }
        }
        self.execute_pending(host, dt, &mut pending);
        let values = self
            .parameters
            .iter_mut()
            .enumerate()
            .map(|(index, parameter)| {
                let animation = &model.animations[index];
                let raw = parameter
                    .evaluate_or_report(host, dt, self.elapsed, &mut pending, &mut self.diagnostics)
                    .or_else(|| {
                        (animation.kind.eq_ignore_ascii_case("Standard")
                            && animation
                                .parameters
                                .split(',')
                                .any(|p| p.eq_ignore_ascii_case("AutoPlay"))
                            && animation.length > 0.0)
                            .then(|| (self.elapsed * 18.0).rem_euclid(f64::from(animation.length)))
                    });
                raw.map(|value| {
                    let frame = if animation.delta {
                        // Delta animations integrate: the code result
                        // is this frame's increment.
                        parameter.delta_value += value;
                        parameter.delta_value as f32
                    } else {
                        value as f32
                    };
                    if animation.wrap && animation.length > 0.0 {
                        frame.rem_euclid(animation.length)
                    } else {
                        frame.clamp(0.0, animation.length)
                    }
                })
            })
            .collect::<Vec<_>>();
        let visibility = self
            .conditions
            .iter_mut()
            .enumerate()
            .map(|(index, parameter)| {
                parameter
                    .evaluate_or_report(host, dt, self.elapsed, &mut pending, &mut self.diagnostics)
                    .map_or(model.visibility[index].default_visible, |value| {
                        value != 0.0
                    })
            })
            .collect::<Vec<_>>();
        self.execute_pending(host, dt, &mut pending);
        for &index in &self.order {
            let node = &model.nodes[index];
            let mut translation = Vec3::ZERO;
            let mut rotation = Quat::IDENTITY;
            let mut scale = Vec3::ONE;
            let mut absolute = [false; 3];
            if let Some(link) = node.animation
                && let Some(animation_indices) = self.track_animations.get(&link)
            {
                // Layered animations compose in animation order.
                // Each track replaces the component it drives, so a
                // later animation wins per component, which matches
                // how MSFS stacks gear, door and control tracks on
                // one node.
                for &animation_index in animation_indices {
                    let animation = &model.animations[animation_index];
                    if let Some(frame) = values[animation_index] {
                        for track in animation.tracks.iter().filter(|t| t.id as usize == link) {
                            if let Some(value) = sample(track, frame) {
                                match track.kind {
                                    0 => {
                                        rotation = Quat::from_array(value.to_array()).normalize();
                                        absolute[0] = animation.absolute;
                                    }
                                    1 => {
                                        scale = value.truncate();
                                        absolute[1] = animation.absolute;
                                    }
                                    2 => {
                                        translation = value.truncate();
                                        absolute[2] = animation.absolute;
                                    }
                                    kind => {
                                        if self.reported_kinds.insert((animation_index, kind)) {
                                            self.diagnostics.push(format!(
                                                "model animation {animation_index} track kind {kind} unsupported; track skipped, other animations continue"
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            let local = if absolute.iter().any(|flag| *flag) {
                // glTF channels are absolute local TRS. Components
                // no absolute track drives keep the bind pose.
                let (bind_scale, bind_rotation, bind_translation) =
                    node.transform.to_scale_rotation_translation();
                Mat4::from_scale_rotation_translation(
                    if absolute[1] { scale } else { bind_scale },
                    if absolute[0] { rotation } else { bind_rotation },
                    if absolute[2] {
                        translation
                    } else {
                        bind_translation
                    },
                )
            } else {
                node.transform * Mat4::from_scale_rotation_translation(scale, rotation, translation)
            };
            self.transforms[index] = node
                .parent
                .map_or(Mat4::IDENTITY, |parent| self.transforms[parent])
                * local;
            self.visible[index] = node
                .visibility
                .is_none_or(|link| visibility.get(link).copied().unwrap_or(true))
                && node
                    .visibility_all
                    .iter()
                    .all(|link| visibility.get(*link).copied().unwrap_or(true))
                && node.parent.is_none_or(|parent| self.visible[parent]);
        }
        Ok(())
    }
}

fn sample(track: &Track, time: f32) -> Option<Vec4> {
    let first = track.keys.first()?;
    let after = track.keys.partition_point(|key| key.time <= time);
    if after == 0 {
        return Some(first.value);
    }
    let a = &track.keys[after - 1];
    let Some(b) = track.keys.get(after) else {
        return Some(a.value);
    };
    let weight = (time - a.time) / (b.time - a.time);
    Some(if track.kind == 0 {
        Vec4::from_array(
            Quat::from_array(a.value.to_array())
                .normalize()
                .slerp(Quat::from_array(b.value.to_array()).normalize(), weight)
                .to_array(),
        )
    } else {
        a.value.lerp(b.value, weight)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use esp_assets::animation::Key;
    #[test]
    fn maps_stream_ids_and_propagates_parent_visibility() {
        let model = Model {
            compat: Default::default(),
            nodes: vec![
                esp_assets::Node {
                    name: String::new(),
                    parent: Some(1),
                    transform: Mat4::from_translation(Vec3::X),
                    animation: Some(42),
                    visibility: None,
                    visibility_all: vec![],
                },
                esp_assets::Node {
                    name: String::new(),
                    parent: None,
                    transform: Mat4::from_rotation_y(std::f32::consts::FRAC_PI_2),
                    animation: None,
                    visibility: Some(0),
                    visibility_all: vec![],
                },
            ],
            materials: vec![],
            lods: vec![],
            animations: vec![esp_assets::animation::Animation {
                name: String::new(),
                length: 10.0,
                kind: "Sim".into(),
                parameters: "AutoPlay".into(),
                source: Some(Source::Code {
                    expression: "5".into(),
                    lag: None,
                }),
                tracks: vec![Track {
                    id: 42,
                    kind: 2,
                    keys: vec![
                        Key {
                            time: 0.0,
                            value: Vec4::ZERO,
                        },
                        Key {
                            time: 10.0,
                            value: Vec4::new(10.0, 0.0, 0.0, 0.0),
                        },
                    ],
                }],
                absolute: false,
                wrap: false,
                delta: false,
            }],
            mouse_rectangles: vec![],
            effects: vec![],
            updates: vec![],
            input_events: vec![],
            behavior_diagnostics: vec![],
            visibility: vec![esp_assets::animation::Visibility {
                default_visible: true,
                source: Some(Source::Code {
                    expression: "0".into(),
                    lag: None,
                }),
            }],
        };
        let mut state = ModelState::new(&model).unwrap();
        state
            .update(&model, &mut crate::variables::Variables::default(), 0.0)
            .unwrap();
        assert!(
            state.transforms[0]
                .transform_point3(Vec3::ZERO)
                .abs_diff_eq(Vec3::new(0.0, 0.0, -6.0), 1e-5)
        );
        assert_eq!(state.visible, [false, false]);
    }
    #[test]
    fn unsupported_animation_expression_degrades_instead_of_failing() {
        let model = Model {
            compat: Default::default(),
            nodes: vec![esp_assets::Node {
                name: String::new(),
                parent: None,
                transform: Mat4::IDENTITY,
                animation: Some(7),
                visibility: None,
                visibility_all: vec![],
            }],
            materials: vec![],
            lods: vec![],
            animations: vec![esp_assets::animation::Animation {
                name: String::new(),
                length: 10.0,
                kind: "Sim".into(),
                parameters: String::new(),
                source: Some(Source::Code {
                    expression: "1 nosuchtoken".into(),
                    lag: None,
                }),
                tracks: vec![Track {
                    id: 7,
                    kind: 2,
                    keys: vec![Key {
                        time: 0.0,
                        value: Vec4::ZERO,
                    }],
                }],
                absolute: false,
                wrap: false,
                delta: false,
            }],
            mouse_rectangles: vec![],
            effects: vec![],
            updates: vec![],
            input_events: vec![],
            behavior_diagnostics: vec![],
            visibility: vec![],
        };
        let mut state = ModelState::new(&model).unwrap();
        state
            .update(&model, &mut crate::variables::Variables::default(), 0.0)
            .unwrap();
        assert_eq!(state.diagnostics.len(), 1);
        assert!(state.diagnostics[0].contains("nosuchtoken"));
    }
    #[test]
    fn interpolates_rotations_and_clamps_translation_endpoints() {
        let mut track = Track {
            id: 0,
            kind: 2,
            keys: vec![
                Key {
                    time: 0.0,
                    value: Vec4::ZERO,
                },
                Key {
                    time: 10.0,
                    value: Vec4::new(10.0, 0.0, 0.0, 0.0),
                },
            ],
        };
        assert_eq!(sample(&track, -1.0), Some(Vec4::ZERO));
        assert_eq!(sample(&track, 20.0), Some(track.keys[1].value));
        assert_eq!(sample(&track, 5.0), Some(Vec4::new(5.0, 0.0, 0.0, 0.0)));
        track.kind = 0;
        track.keys[0].value = Vec4::W;
        track.keys[1].value = Vec4::from_array(Quat::from_rotation_y(1.0).to_array());
        assert!(
            Quat::from_array(sample(&track, 5.0).unwrap().to_array())
                .abs_diff_eq(Quat::from_rotation_y(0.5), 1e-6)
        );
    }
    #[test]
    fn lag_limits_keyframes_per_second() {
        let (mut parameter, diagnostic) = Parameter::new(
            Some(&Source::Code {
                expression: "100".into(),
                lag: Some(50.0),
            }),
            "test".into(),
            Some(0.0),
            "holding",
        );
        assert!(diagnostic.is_none());
        parameter.value = Some(0.0);
        assert_eq!(
            parameter
                .evaluate(
                    &mut crate::variables::Variables::default(),
                    0.1,
                    0.1,
                    &mut Vec::new()
                )
                .unwrap(),
            Some(5.0)
        );
    }
    #[test]
    fn unsupported_animation_token_degrades_per_animation() {
        let animation = |expression: &str, id: u32, kind: u32| esp_assets::animation::Animation {
            name: String::new(),
            length: 10.0,
            kind: "Sim".into(),
            parameters: String::new(),
            source: Some(Source::Code {
                expression: expression.into(),
                lag: None,
            }),
            tracks: vec![Track {
                id,
                kind,
                keys: vec![
                    Key {
                        time: 0.0,
                        value: Vec4::ZERO,
                    },
                    Key {
                        time: 10.0,
                        value: Vec4::new(10.0, 0.0, 0.0, 0.0),
                    },
                ],
            }],
            absolute: false,
            wrap: false,
            delta: false,
        };
        let node = |animation: usize| esp_assets::Node {
            name: String::new(),
            parent: None,
            transform: Mat4::IDENTITY,
            animation: Some(animation),
            visibility: Some(0),
            visibility_all: vec![],
        };
        let model = Model {
            compat: Default::default(),
            nodes: vec![node(1), node(2), node(3)],
            materials: vec![],
            lods: vec![],
            animations: vec![
                animation("q7", 1, 2),
                animation("5", 2, 2),
                animation("5", 3, 7),
            ],
            mouse_rectangles: vec![],
            effects: vec![],
            updates: vec![],
            input_events: vec![],
            behavior_diagnostics: vec![],
            visibility: vec![esp_assets::animation::Visibility {
                default_visible: true,
                source: Some(Source::Code {
                    expression: "q7".into(),
                    lag: None,
                }),
            }],
        };
        let mut state = ModelState::new(&model).unwrap();
        for _ in 0..3 {
            state
                .update(&model, &mut crate::variables::Variables::default(), 0.1)
                .unwrap();
        }
        // The broken animation holds frame 0, the good one still moves,
        // the unsupported track kind is skipped, and broken visibility
        // falls back to its default. Each failure is reported once.
        assert_eq!(state.transforms[0].transform_point3(Vec3::ZERO), Vec3::ZERO);
        assert_eq!(
            state.transforms[1].transform_point3(Vec3::ZERO),
            Vec3::new(5.0, 0.0, 0.0)
        );
        assert_eq!(state.transforms[2].transform_point3(Vec3::ZERO), Vec3::ZERO);
        assert_eq!(state.visible, [true, true, true]);
        assert_eq!(state.diagnostics.len(), 3, "{:?}", state.diagnostics);
        assert!(state.diagnostics[0].contains("unsupported calculator token q7"));
        assert!(state.diagnostics[1].contains("model visibility 0"));
        assert!(state.diagnostics[2].contains("track kind 7"));
    }
    #[test]
    fn behavior_updates_inputs_mouse_and_layered_tracks_execute() {
        let animation = |name: &str, code: &str, kind: u32, wrap: bool, delta: bool| {
            esp_assets::animation::Animation {
                name: name.into(),
                length: 10.0,
                kind: "MSFS".into(),
                parameters: String::new(),
                source: Some(Source::Code {
                    expression: code.into(),
                    lag: None,
                }),
                tracks: vec![Track {
                    id: 0,
                    kind,
                    keys: vec![
                        Key {
                            time: 0.0,
                            value: Vec4::ZERO,
                        },
                        Key {
                            time: 10.0,
                            value: if kind == 1 {
                                Vec4::new(2.0, 2.0, 2.0, 0.0)
                            } else {
                                Vec4::new(10.0, 0.0, 0.0, 0.0)
                            },
                        },
                    ],
                }],
                absolute: true,
                wrap,
                delta,
            }
        };
        let model = Model {
            compat: Default::default(),
            nodes: vec![esp_assets::Node {
                name: "PART".into(),
                parent: None,
                // Absolute glTF tracks replace this bind pose.
                transform: Mat4::from_translation(Vec3::new(100.0, 0.0, 0.0)),
                animation: Some(0),
                visibility: Some(0),
                visibility_all: vec![1],
            }],
            materials: vec![],
            lods: vec![],
            animations: vec![
                animation("move", "(L:MOVE, number)", 2, false, false),
                animation("scale", "10", 1, false, false),
                animation("spin", "3", 2, true, true),
            ],
            mouse_rectangles: vec![esp_assets::ModelMouseRectangle {
                flags: 0,
                key_event: None,
                node: Some(0),
                callbacks: vec![("LEFT_SINGLE".into(), "7 (>B:TEST_SWITCH_Set)".into())],
            }],
            effects: vec![],
            updates: vec![esp_assets::animation::Update {
                expression: "1 (>L:READY, bool) (O:COUNT, number) 1 + (>O:COUNT, number)".into(),
                once: true,
                frequency_hz: None,
                label: "test".into(),
            }],
            input_events: vec![esp_assets::animation::InputEvent {
                name: "TEST_SWITCH".into(),
                value_code: Some("(L:SWITCH, enum)".into()),
                set_code: Some("p0 (>L:SWITCH, enum) p0 (>L:MOVE, number)".into()),
                inc_code: None,
                dec_code: None,
                init_code: Some("0 (>L:SWITCH, enum)".into()),
            }],
            behavior_diagnostics: vec![],
            visibility: vec![
                esp_assets::animation::Visibility {
                    default_visible: true,
                    source: Some(Source::Code {
                        expression: "(L:READY, bool)".into(),
                        lag: None,
                    }),
                },
                esp_assets::animation::Visibility {
                    default_visible: true,
                    source: Some(Source::Code {
                        expression: "(L:SWITCH, enum) 7 ==".into(),
                        lag: None,
                    }),
                },
            ],
        };
        let mut variables = crate::variables::Variables::default();
        let mut state = ModelState::new(&model).unwrap();
        state.update(&model, &mut variables, 0.1).unwrap();
        assert_eq!(state.visible, [false]);
        assert!(state.dispatch_mouse(0, MouseEvent::LeftSingle, &mut variables));
        state.update(&model, &mut variables, 0.1).unwrap();
        assert_eq!(state.visible, [true]);
        // Layered: translation frame 7, scale 2, delta spin track
        // is later and wins translation at frame 6 after two runs.
        assert_eq!(
            state.transforms[0].transform_point3(Vec3::ONE),
            Vec3::new(8.0, 2.0, 2.0)
        );
        assert_eq!(
            variables
                .read(&Reference::new('B', "TEST_SWITCH", None))
                .unwrap(),
            Value::Number(7.0)
        );
        assert_eq!(state.input_event_names(), ["TEST_SWITCH"]);
    }
}
