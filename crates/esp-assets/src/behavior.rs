//! MSFS model behavior XML execution.
//!
//! A ModelInfo file carries a `<Behaviors>` tree of components,
//! template uses and includes. Package templates expand textually
//! with `#PARAM#` substitution; stock Asobo templates are absent
//! from Community packages, so the common ones are implemented
//! here from their call-site parameters. The result binds onto the
//! engine Model: visibility conditions and mouse rectangles by
//! node name, animations by glTF animation name, update scripts
//! and published input events.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::animation::{InputEvent, Source, Update, Visibility};
use crate::{Model, ModelMouseRectangle};

#[derive(Clone, Debug, Default)]
struct Element {
    name: String,
    attrs: Vec<(String, String)>,
    children: Vec<Element>,
    text: String,
}

impl Element {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
    fn child(&self, name: &str) -> Option<&Element> {
        self.children
            .iter()
            .find(|child| child.name.eq_ignore_ascii_case(name))
    }
    fn text_trimmed(&self) -> String {
        self.text.trim().to_string()
    }
}

fn parse_xml(text: &str) -> Result<Element> {
    // Some packages close ModelBehaviors as Behaviors; MSFS
    // tolerates it, so repair that one mismatch and retry.
    let repaired;
    let text = match roxmltree::Document::parse(text) {
        Ok(_) => text,
        Err(_) if text.contains("</Behaviors>") => {
            repaired = text.replace("</Behaviors>", "</ModelBehaviors>");
            &repaired
        }
        Err(_) => text,
    };
    let document = roxmltree::Document::parse(text).context("parsing behavior XML")?;
    fn convert(node: roxmltree::Node) -> Element {
        let mut element = Element {
            name: node.tag_name().name().to_string(),
            attrs: node
                .attributes()
                .map(|attr| (attr.name().to_string(), attr.value().to_string()))
                .collect(),
            children: Vec::new(),
            text: String::new(),
        };
        for child in node.children() {
            if child.is_element() {
                element.children.push(convert(child));
            } else if child.is_text()
                && let Some(text) = child.text()
            {
                // Comments also carry text in roxmltree; code
                // elements with an XML comment inside must not
                // inherit the comment as calculator tokens.
                element.text.push_str(text);
            }
        }
        element
    }
    Ok(convert(document.root_element()))
}

type Params = HashMap<String, String>;

fn substitute(text: &str, params: &Params) -> String {
    let mut out = text.to_string();
    // Longest keys first so #NODE_ID_SEQ1# wins over #NODE_ID#.
    let mut keys: Vec<&String> = params.keys().collect();
    keys.sort_by_key(|key| std::cmp::Reverse(key.len()));
    for _ in 0..8 {
        let before = out.clone();
        for key in &keys {
            let token = format!("#{key}#");
            if out.contains(&token) {
                out = out.replace(&token, &params[*key]);
            }
        }
        if out == before {
            break;
        }
    }
    out
}

/// Drop `#PARAM#` tokens nobody supplied. In code positions an
/// empty expansion is what the simulator produces for an unset
/// optional parameter.
fn strip_unresolved(text: &str) -> String {
    strip_unresolved_with(text, "")
}

/// In RPN code an unset parameter expands to nothing in the
/// simulator, which would leave a bare operator and underflow
/// the calculator stack. Zero keeps the expression evaluable.
/// A variable reference built from an unset parameter, such as
/// `(#SIMVAR#, #UNITS#)` or `(#TOGGLE#_LOCK)`, is not a valid
/// reference at all, so the whole parenthesised group becomes
/// zero instead of leaving `0, 0` or `0_LOCK` tokens behind.
fn strip_unresolved_code(text: &str) -> String {
    let mut cleaned = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('(') {
        let Some(close) = rest[open..].find(')') else {
            break;
        };
        let group = &rest[open..=open + close];
        if group.contains('#') && !group.contains('{') {
            cleaned.push_str(&rest[..open]);
            cleaned.push('0');
            rest = &rest[open + close + 1..];
        } else {
            cleaned.push_str(&rest[..=open]);
            rest = &rest[open + 1..];
        }
    }
    cleaned.push_str(rest);
    strip_unresolved_with(&cleaned, "0")
}

fn strip_unresolved_with(text: &str, replacement: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('#') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('#') {
            Some(end)
                if end > 0
                    && after[..end]
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_') =>
            {
                out.push_str(replacement);
                rest = &after[end + 1..];
            }
            _ => {
                out.push('#');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn truthy(value: Option<&String>) -> bool {
    match value {
        None => false,
        Some(value) => {
            let value = value.trim();
            !value.is_empty()
                && !value.eq_ignore_ascii_case("false")
                && value != "0"
                && value != "0.0"
        }
    }
}

fn process_value(element: &Element, params: &Params) -> String {
    let raw = substitute(&element.text_trimmed(), params);
    match element.attr("Process") {
        Some(kind) if kind.eq_ignore_ascii_case("Int") || kind.eq_ignore_ascii_case("Float") => {
            // Simple arithmetic: `1 #X# -`, `#X# 1 +`, or a lone
            // number. Anything richer stays textual.
            let parts: Vec<&str> = raw.split_whitespace().collect();
            let number = |s: &str| s.parse::<f64>().ok();
            let value = match parts.as_slice() {
                [a] => number(a),
                [a, b, op] => match (number(a), number(b)) {
                    (Some(a), Some(b)) => Some(match *op {
                        "+" => a + b,
                        "-" => a - b,
                        "*" => a * b,
                        "/" if b != 0.0 => a / b,
                        _ => return raw,
                    }),
                    _ => None,
                },
                _ => None,
            };
            match value {
                Some(value) if kind.eq_ignore_ascii_case("Int") => {
                    format!("{}", value as i64)
                }
                Some(value) => {
                    let text = format!("{value}");
                    text
                }
                None => raw,
            }
        }
        _ => raw,
    }
}

/// Collect parameter elements (direct children that are not
/// structural) into params, honouring Condition and Switch
/// wrappers. Values substitute against params as they accumulate,
/// so later parameters can build on earlier ones.
fn collect_params(element: &Element, params: &mut Params, depth: usize) {
    collect_params_mode(element, params, depth, true);
}

/// With `overwrite` false, existing values win: template
/// defaults fill only what the caller did not supply, while
/// conditions and substitutions still see the caller scope.
fn collect_params_mode(element: &Element, params: &mut Params, depth: usize, overwrite: bool) {
    if depth > 16 {
        return;
    }
    for child in &element.children {
        match child.name.to_ascii_lowercase().as_str() {
            "condition" => {
                let branch = if condition_true(child, params) {
                    child.child("True")
                } else {
                    child.child("False")
                };
                match branch {
                    Some(branch) => collect_params_mode(branch, params, depth + 1, overwrite),
                    None => {
                        if condition_true(child, params) {
                            collect_params_mode(child, params, depth + 1, overwrite);
                        }
                    }
                }
            }
            "switch" => {
                if let Some(branch) = switch_branch(child, params) {
                    collect_params_mode(branch, params, depth + 1, overwrite);
                }
            }
            "parameters" => collect_params_mode(child, params, depth + 1, overwrite),
            "true" | "false" | "case" | "default" => {
                collect_params_mode(child, params, depth + 1, overwrite)
            }
            _ => {
                if child.children.is_empty()
                    || child
                        .children
                        .iter()
                        .all(|c| c.name.eq_ignore_ascii_case("Condition"))
                {
                    let key = child.name.to_ascii_uppercase();
                    if overwrite || !params.contains_key(&key) {
                        let value = process_value(child, params);
                        params.insert(key, value);
                    }
                }
            }
        }
    }
}

fn condition_true(element: &Element, params: &Params) -> bool {
    if let Some(name) = element.attr("Check") {
        return truthy(params.get(&name.to_ascii_uppercase()));
    }
    if let Some(name) = element.attr("Valid") {
        return params
            .get(&name.to_ascii_uppercase())
            .is_some_and(|value| !value.trim().is_empty());
    }
    if let Some(name) = element.attr("NotEmpty") {
        return params
            .get(&name.to_ascii_uppercase())
            .is_some_and(|value| !value.trim().is_empty());
    }
    if let Some(comparison) = element.child("Test").and_then(|t| t.children.first()) {
        let value = comparison
            .child("Value")
            .map(|v| substitute(&v.text_trimmed(), params))
            .unwrap_or_default();
        let value = params
            .get(&value.to_ascii_uppercase())
            .cloned()
            .unwrap_or(value);
        let number = comparison
            .child("Number")
            .and_then(|n| n.text_trimmed().parse::<f64>().ok())
            .unwrap_or(0.0);
        let value = value.trim().parse::<f64>().unwrap_or(0.0);
        return match comparison.name.to_ascii_lowercase().as_str() {
            "greater" => value > number,
            "less" => value < number,
            "equal" => value == number,
            "greaterequal" | "greaterorequal" => value >= number,
            "lessequal" | "lessorequal" => value <= number,
            "notequal" => value != number,
            _ => false,
        };
    }
    true
}

fn switch_branch<'a>(element: &'a Element, params: &Params) -> Option<&'a Element> {
    let param_value = element
        .attr("Param")
        .and_then(|name| params.get(&name.to_ascii_uppercase()))
        .map(|value| substitute(value, params));
    let mut fallback = None;
    for child in &element.children {
        if child.name.eq_ignore_ascii_case("Default") {
            fallback = Some(child);
        } else if child.name.eq_ignore_ascii_case("Case") {
            if let Some(check) = child.attr("Check") {
                if truthy(params.get(&check.to_ascii_uppercase())) {
                    return Some(child);
                }
            } else if let (Some(want), Some(have)) = (child.attr("Value"), &param_value)
                && want.trim().eq_ignore_ascii_case(have.trim())
            {
                return Some(child);
            }
        }
    }
    fallback
}

struct Template {
    defaults: Vec<Element>,
    overrides: Vec<Element>,
    body: Vec<Element>,
}

pub struct Behavior {
    templates: HashMap<String, Template>,
    roots: Vec<Element>,
    pub diagnostics: Vec<String>,
}

fn resolve_include(
    package_root: &Path,
    including_file: &Path,
    element: &Element,
) -> Option<PathBuf> {
    let (value, relative) = if let Some(value) = element.attr("ModelBehaviorFile") {
        (value, false)
    } else if let Some(value) = element.attr("Path") {
        (value, false)
    } else {
        (element.attr("RelativeFile")?, true)
    };
    let normalized = value.replace('\\', "/");
    let base = if relative {
        including_file
            .parent()
            .unwrap_or(package_root)
            .to_path_buf()
    } else {
        package_root.join("ModelBehaviorDefs")
    };
    crate::resolve_path(&base, &normalized).ok().or_else(|| {
        // Some packages reference their own files relative to the
        // model folder instead of ModelBehaviorDefs.
        including_file
            .parent()
            .and_then(|dir| crate::resolve_path(dir, &normalized).ok())
    })
}

impl Behavior {
    /// Load a ModelInfo XML and everything it includes from the
    /// package. Missing stock includes degrade to a diagnostic:
    /// their templates are implemented from call sites instead.
    pub fn load(package_root: &Path, model_info: &Path) -> Result<Self> {
        let mut behavior = Behavior {
            templates: HashMap::new(),
            roots: Vec::new(),
            diagnostics: Vec::new(),
        };
        let mut seen = HashSet::new();
        behavior.load_file(package_root, model_info, &mut seen, true)?;
        Ok(behavior)
    }

    fn load_file(
        &mut self,
        package_root: &Path,
        path: &Path,
        seen: &mut HashSet<PathBuf>,
        is_root: bool,
    ) -> Result<()> {
        let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        if !seen.insert(canonical) {
            return Ok(());
        }
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let root = parse_xml(&text).with_context(|| format!("parsing {}", path.display()))?;
        self.absorb(package_root, path, &root, seen, is_root)
    }

    fn absorb(
        &mut self,
        package_root: &Path,
        path: &Path,
        element: &Element,
        seen: &mut HashSet<PathBuf>,
        collect_roots: bool,
    ) -> Result<()> {
        for child in &element.children {
            match child.name.to_ascii_lowercase().as_str() {
                "include" | "includebase" => {
                    match resolve_include(package_root, path, child) {
                        Some(included) => {
                            // IncludeBase behaviors merge before the
                            // including file's own, which the visit
                            // order here already gives.
                            if let Err(error) = self.load_file(package_root, &included, seen, true)
                            {
                                self.diagnostics.push(format!(
                                    "behavior include {}: {error:#}",
                                    included.display()
                                ));
                            }
                        }
                        None => {
                            let name = child
                                .attr("ModelBehaviorFile")
                                .or_else(|| child.attr("Path"))
                                .or_else(|| child.attr("RelativeFile"))
                                .unwrap_or("?");
                            self.diagnostics
                                .push(format!("behavior include {name} not in package; stock templates implemented from call sites"));
                        }
                    }
                }
                "template" => {
                    if let Some(name) = child.attr("Name") {
                        // Both spellings occur, sometimes several
                        // blocks in sequence: the legacy
                        // Default/OverrideTemplateParameters and
                        // Parameters Type="Default"/"Override".
                        let kind = |c: &Element| {
                            if c.name.eq_ignore_ascii_case("DefaultTemplateParameters")
                                || (c.name.eq_ignore_ascii_case("Parameters")
                                    && c.attr("Type")
                                        .is_some_and(|t| t.eq_ignore_ascii_case("Default")))
                            {
                                Some(true)
                            } else if c.name.eq_ignore_ascii_case("OverrideTemplateParameters")
                                || (c.name.eq_ignore_ascii_case("Parameters")
                                    && c.attr("Type")
                                        .is_some_and(|t| t.eq_ignore_ascii_case("Override")))
                            {
                                Some(false)
                            } else {
                                None
                            }
                        };
                        let defaults = child
                            .children
                            .iter()
                            .filter(|c| kind(c) == Some(true))
                            .cloned()
                            .collect();
                        let overrides = child
                            .children
                            .iter()
                            .filter(|c| kind(c) == Some(false))
                            .cloned()
                            .collect();
                        let body = child
                            .children
                            .iter()
                            .filter(|c| kind(c).is_none())
                            .cloned()
                            .collect();
                        self.templates.insert(
                            name.to_ascii_uppercase(),
                            Template {
                                defaults,
                                overrides,
                                body,
                            },
                        );
                    }
                }
                "behaviors" | "modelbehaviors" => {
                    self.absorb(package_root, path, child, seen, collect_roots)?;
                }
                "lods" | "modelattachments" | "nodeanimation" => {}
                _ => {
                    if collect_roots {
                        self.roots.push(child.clone());
                    }
                }
            }
        }
        Ok(())
    }

    /// Expand the behavior tree and bind it onto the model.
    pub fn apply(&self, model: &mut Model) {
        let mut binder = Binder {
            behavior: self,
            model,
            diagnostics: Vec::new(),
            unknown_templates: HashSet::new(),
        };
        let params = Params::new();
        for root in &self.roots {
            binder.walk(root, &params, None, 0);
        }
        let mut diagnostics = self.diagnostics.clone();
        diagnostics.extend(binder.diagnostics);
        if !binder.unknown_templates.is_empty() {
            let mut names: Vec<_> = binder.unknown_templates.into_iter().collect();
            names.sort();
            diagnostics.push(format!(
                "{} behavior template(s) not implemented, parameters still bound where generic: {}",
                names.len(),
                names.join(", ")
            ));
        }
        let mut seen = HashSet::new();
        diagnostics.retain(|diagnostic| seen.insert(diagnostic.clone()));
        binder.model.behavior_diagnostics = diagnostics;
    }
}

struct Binder<'a> {
    behavior: &'a Behavior,
    model: &'a mut Model,
    diagnostics: Vec<String>,
    unknown_templates: HashSet<String>,
}

impl Binder<'_> {
    fn node_index(&self, name: &str) -> Option<usize> {
        self.model
            .nodes
            .iter()
            .position(|node| node.name.eq_ignore_ascii_case(name.trim()))
    }

    fn walk(&mut self, element: &Element, params: &Params, node: Option<&str>, depth: usize) {
        if depth > 64 {
            self.diagnostics
                .push("behavior expansion depth limit reached".into());
            return;
        }
        match element.name.to_ascii_lowercase().as_str() {
            "component" => {
                let node_name = element
                    .attr("Node")
                    .map(|name| strip_unresolved(&substitute(name, params)))
                    .filter(|name| !name.trim().is_empty());
                let node = node_name.as_deref().or(node);
                for child in &element.children {
                    self.walk(child, params, node, depth + 1);
                }
            }
            "usetemplate" => {
                let raw_name = element.attr("Name").unwrap_or_default();
                let name = strip_unresolved(&substitute(raw_name, params));
                let mut call_params = params.clone();
                collect_params(element, &mut call_params, 0);
                self.use_template(&name, &call_params, node, depth + 1);
            }
            "useinputevent" => {
                let mut call_params = params.clone();
                collect_params(element, &mut call_params, 0);
                if let Some(id) = element.attr("ID") {
                    call_params
                        .entry("INPUT_EVENT_ID_SOURCE".into())
                        .or_insert_with(|| substitute(id, params));
                }
                self.input_event(&call_params);
            }
            "inputevent" => {
                // Definition with Extend presets: the preset target
                // names the stock handling template; the actual
                // codes arrive at each UseInputEvent site.
                if let Some(id) = element.attr("ID") {
                    self.diagnostics.push(format!(
                        "input event definition {id} registered from use sites"
                    ));
                }
            }
            "condition" => {
                let branch = if condition_true(element, params) {
                    element.child("True")
                } else {
                    element.child("False")
                };
                match branch {
                    Some(branch) => {
                        for child in &branch.children {
                            self.walk(child, params, node, depth + 1);
                        }
                    }
                    None => {
                        if condition_true(element, params) {
                            for child in &element.children {
                                self.walk(child, params, node, depth + 1);
                            }
                        }
                    }
                }
            }
            "switch" => {
                if let Some(branch) = switch_branch(element, params) {
                    for child in &branch.children {
                        self.walk(child, params, node, depth + 1);
                    }
                }
            }
            "update" => {
                let once = element
                    .attr("Once")
                    .is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1");
                let frequency = element
                    .attr("Frequency")
                    .or_else(|| element.attr("Fraquency"))
                    .and_then(|v| substitute(v, params).parse::<f64>().ok());
                let code = strip_unresolved_code(&substitute(&element.text_trimmed(), params));
                if !code.trim().is_empty() {
                    self.model.updates.push(Update {
                        expression: code,
                        once,
                        frequency_hz: frequency,
                        label: "behavior update".into(),
                    });
                }
            }
            "visibility" => {
                if let Some(code) = element
                    .child("Parameter")
                    .and_then(|p| p.child("Code"))
                    .map(|c| strip_unresolved_code(&substitute(&c.text_trimmed(), params)))
                {
                    self.bind_visibility(node, &code);
                }
            }
            "animation" => {
                let name = element
                    .child("Parameter")
                    .and_then(|p| p.child("Sim"))
                    .map(|c| c.text_trimmed());
                if let (Some(name), Some(code)) = (
                    name,
                    element
                        .child("Parameter")
                        .and_then(|p| p.child("Code"))
                        .map(|c| strip_unresolved_code(&substitute(&c.text_trimmed(), params))),
                ) {
                    let mut call_params = params.clone();
                    call_params.insert("ANIM_NAME".into(), name);
                    call_params.insert("ANIM_CODE".into(), code);
                    self.bind_animation(&call_params);
                }
            }
            "parameters" | "true" | "false" | "case" | "default" | "behaviors"
            | "modelbehaviors" => {
                for child in &element.children {
                    self.walk(child, params, node, depth + 1);
                }
            }
            _ => {
                for child in &element.children {
                    self.walk(child, params, node, depth + 1);
                }
            }
        }
    }

    fn use_template(&mut self, name: &str, call_params: &Params, node: Option<&str>, depth: usize) {
        let upper = name.to_ascii_uppercase();
        if let Some(template) = self.behavior.templates.get(&upper) {
            let mut params = call_params.clone();
            // Defaults fill only what the caller did not supply,
            // then overrides replace unconditionally. Both see
            // the accumulating scope, so a later block can build
            // on an earlier one and conditions test caller values.
            for defaults in &template.defaults {
                collect_params_mode(defaults, &mut params, 0, false);
            }
            for overrides in &template.overrides {
                collect_params(overrides, &mut params, 0);
            }
            for child in &template.body.clone() {
                self.walk(child, &params, node, depth + 1);
            }
            return;
        }
        if self.stock_template(&upper, call_params, node, depth) {
            return;
        }
        // Unknown template: still bind the generic parameters it
        // was called with, which covers most switch, knob and
        // instrument templates whose logic is in the call site.
        self.unknown_templates.insert(name.to_string());
        self.bind_generic(call_params, node);
    }

    fn param(&self, params: &Params, key: &str) -> Option<String> {
        params
            .get(key)
            .map(|value| {
                let value = substitute(value, params);
                // Double-escaped entities in code strings.
                let value = value
                    .replace("&gt;", ">")
                    .replace("&lt;", "<")
                    .replace("&quot;", "\"")
                    .replace("&amp;", "&");
                if key.ends_with("_CODE") || key == "CALLBACKCODE" {
                    strip_unresolved_code(&value)
                } else {
                    strip_unresolved(&value)
                }
            })
            .filter(|value| !value.trim().is_empty())
    }

    fn target_node(&self, params: &Params, node: Option<&str>) -> Option<String> {
        self.param(params, "NODE_ID")
            .or_else(|| self.param(params, "NODE"))
            .or_else(|| self.param(params, "ANIM_NODE_ID"))
            .or_else(|| node.map(str::to_string))
    }

    fn bind_visibility(&mut self, node: Option<&str>, code: &str) {
        let Some(node_name) = node else {
            return;
        };
        let Some(index) = self.node_index(node_name) else {
            self.diagnostics
                .push(format!("visibility node {node_name} not in model"));
            return;
        };
        let condition = self.model.visibility.len();
        self.model.visibility.push(Visibility {
            default_visible: true,
            source: Some(Source::Code {
                expression: code.to_string(),
                lag: None,
            }),
        });
        let target = &mut self.model.nodes[index];
        if target.visibility.is_none() {
            target.visibility = Some(condition);
        } else {
            target.visibility_all.push(condition);
        }
    }

    fn bind_animation(&mut self, params: &Params) {
        let Some(name) = self.param(params, "ANIM_NAME") else {
            return;
        };
        let code = self
            .param(params, "ANIM_CODE")
            .or_else(|| self.default_anim_code(params, &name));
        let Some(code) = code else {
            return;
        };
        let length = self
            .param(params, "ANIM_LENGTH")
            .and_then(|v| v.trim().parse::<f32>().ok())
            .filter(|v| *v > 0.0)
            .unwrap_or(100.0);
        let lag = self
            .param(params, "ANIM_LAG")
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| *v > 0.0);
        let tire = name.to_ascii_lowercase().contains("tire");
        let wrap = tire
            || self
                .param(params, "ANIM_WRAP")
                .is_some_and(|v| v.eq_ignore_ascii_case("true") || v.trim() == "1");
        let delta = tire
            || self
                .param(params, "ANIM_DELTA")
                .is_some_and(|v| v.eq_ignore_ascii_case("true") || v.trim() == "1");
        let Some(animation) = self
            .model
            .animations
            .iter_mut()
            .find(|a| a.name.eq_ignore_ascii_case(name.trim()))
        else {
            self.diagnostics
                .push(format!("animation {name} not in model"));
            return;
        };
        // Rescale key times from the normalized 0..100 the glTF
        // conversion stored to this behavior length.
        if (animation.length - length).abs() > f32::EPSILON && animation.length > 0.0 {
            let scale = length / animation.length;
            for track in &mut animation.tracks {
                for key in &mut track.keys {
                    key.time *= scale;
                }
            }
            animation.length = length;
        }
        animation.source = Some(Source::Code {
            expression: code,
            lag,
        });
        animation.wrap = wrap;
        animation.delta = delta;
    }

    fn default_anim_code(&self, params: &Params, name: &str) -> Option<String> {
        let lower = name.to_ascii_lowercase();
        let invert = self
            .param(params, "INVERT_ANIM")
            .is_some_and(|v| v.eq_ignore_ascii_case("true") || v.trim() == "1");
        let length = self
            .param(params, "ANIM_LENGTH")
            .and_then(|v| v.trim().parse::<f64>().ok())
            .unwrap_or(100.0);
        // Stock push-button and switch templates carry no
        // ANIM_CODE: the button frame is its down state, the
        // switch frame is whichever STATE test holds.
        let state_tests: Vec<(usize, String)> = (0..8)
            .filter_map(|i| {
                self.param(params, &format!("STATE{i}_TEST"))
                    .map(|test| (i, test))
            })
            .collect();
        let state_count = state_tests.last().map(|(i, _)| i + 1).unwrap_or(0);
        let code = if self
            .param(params, "LOCK_NODE_ID")
            .is_some_and(|lock| lock.trim().eq_ignore_ascii_case(name.trim()))
            && let Some(toggle) = self.param(params, "TOGGLE_SIMVAR")
        {
            // Guard cover over a covered push button: its frame
            // is the lock variable the click code toggles.
            format!("({}_LOCK, Bool) {length} *", toggle.trim())
        } else if let Some(down) = self.param(params, "DOWN_STATE_CODE") {
            format!("{down} {length} *")
        } else if state_count > 1 {
            let step = length / (state_count - 1) as f64;
            let terms: Vec<String> = state_tests
                .iter()
                .filter(|(i, _)| *i > 0)
                .map(|(i, test)| format!("{test} {} *", step * *i as f64))
                .collect();
            // RPN sum: every term first, then one + per extra
            // term. Joining with infix " + " underflows the
            // calculator stack on any switch past two states.
            let mut code = terms.join(" ");
            for _ in 1..terms.len() {
                code.push_str(" +");
            }
            code
        } else if lower.contains("door") && self.param(params, "ID").is_some() {
            let id = self.param(params, "ID").unwrap();
            format!("(A:EXIT OPEN:{}, percent over 100) {length} *", id.trim())
        } else if lower.contains("tire") {
            // Rolling increment per frame, integrated by the
            // delta animation path and wrapped over the keys.
            "(A:GROUND VELOCITY, knots) (A:ANIMATION DELTA TIME, seconds) * 13.6 *".into()
        } else if lower.contains("gear") && !lower.contains("door") {
            // Gear down is the full frame in MSFS percent keys.
            let index = if lower.starts_with('c') || lower.contains("center") {
                0
            } else if lower.starts_with('l') || lower.contains("left") {
                1
            } else {
                2
            };
            format!(
                "(A:GEAR ANIMATION POSITION:{index}, percent) {} *",
                length / 100.0
            )
        } else if lower.contains("elevator") && !lower.contains("trim") {
            "(A:ELEVATOR DEFLECTION PCT, percent over 100) 50 * 50 +".into()
        } else if lower.contains("aileron") {
            if lower.contains("right") || lower.starts_with('r') {
                "(A:AILERON RIGHT DEFLECTION PCT, percent over 100) 50 * 50 +".into()
            } else {
                "(A:AILERON LEFT DEFLECTION PCT, percent over 100) 50 * 50 +".into()
            }
        } else if lower.contains("rudder") && !lower.contains("trim") {
            "(A:RUDDER DEFLECTION PCT, percent over 100) 50 * 50 +".into()
        } else if lower.contains("flap") {
            "(A:FLAPS HANDLE PERCENT, percent over 100) 100 *".into()
        } else if lower.contains("slat") {
            "(A:LEADING EDGE FLAPS LEFT PERCENT, percent over 100) 100 *".into()
        } else if lower.contains("spoiler") {
            "(A:SPOILERS HANDLE POSITION, percent over 100) 100 *".into()
        } else if lower.contains("trim") {
            "(A:ELEVATOR TRIM PCT, percent over 100) 50 * 50 +".into()
        } else if let (Some(var), Some(kind)) = (
            self.param(params, "SWITCH_POSITION_VAR"),
            self.param(params, "SWITCH_POSITION_TYPE"),
        ) {
            format!("({kind}:{var}, enum) {length} *")
        } else {
            return None;
        };
        Some(if invert {
            format!("{length} {code} -")
        } else {
            code
        })
    }

    fn bind_mouse(&mut self, params: &Params, node: Option<&str>) {
        let node_name = self.target_node(params, node);
        let Some(node_name) = node_name else {
            return;
        };
        let Some(index) = self.node_index(&node_name) else {
            return;
        };
        let mut callbacks = Vec::new();
        for (param, event) in [
            ("LEFT_SINGLE_CODE", "LEFT_SINGLE"),
            ("LEFT_LEAVE_CODE", "LEFT_RELEASE"),
            ("LEFT_RELEASE_CODE", "LEFT_RELEASE"),
            ("DOWN_CODE", "LEFT_SINGLE"),
            ("UP_CODE", "LEFT_RELEASE"),
            ("CLOCKWISE_CODE", "WHEEL_UP"),
            ("ANTICLOCKWISE_CODE", "WHEEL_DOWN"),
            ("CLOCKWISE_CODE_DEFAULT_IM", "WHEEL_UP"),
            ("ANTICLOCKWISE_CODE_DEFAULT_IM", "WHEEL_DOWN"),
            ("SHORT_CLICK_CODE", "LEFT_SINGLE"),
            ("LONG_CLICK_CODE", "LEFT_DRAG"),
            ("DRAG_CODE", "LEFT_DRAG"),
            ("INTERACT_CODE", "LEFT_SINGLE"),
            ("CALLBACKCODE", "CALLBACK"),
            ("CALLBACKCODE_DEFAULT_IM", "CALLBACK"),
        ] {
            if let Some(code) = self.param(params, param) {
                callbacks.push((event.to_string(), code));
            }
        }
        if callbacks.is_empty() {
            return;
        }
        let flags = (1 << 29) | (1 << 17) | (1 << 23) | (1 << 14) | (1 << 13);
        let rectangle = self.model.mouse_rectangles.len();
        self.model.mouse_rectangles.push(ModelMouseRectangle {
            flags,
            key_event: None,
            node: Some(index),
            callbacks,
        });
        for lod in &mut self.model.lods {
            for mesh in &mut lod.meshes {
                if mesh.node == index && mesh.mouse_rectangle < 0 {
                    mesh.mouse_rectangle = rectangle as i32;
                }
            }
        }
    }

    fn input_event(&mut self, params: &Params) {
        let source = self.param(params, "INPUT_EVENT_ID_SOURCE");
        let ie_name = self.param(params, "IE_NAME");
        let name = match (source, ie_name) {
            (Some(source), Some(ie)) if !ie.eq_ignore_ascii_case(&source) => {
                format!("{source}_{ie}")
            }
            (Some(source), _) => source,
            (None, Some(ie)) => ie,
            (None, None) => return,
        };
        let event = InputEvent {
            name: name.clone(),
            value_code: self.param(params, "VALUE_CODE"),
            set_code: self.param(params, "SET_CODE"),
            inc_code: self.param(params, "INC_CODE"),
            dec_code: self.param(params, "DEC_CODE"),
            init_code: self.param(params, "INIT_CODE"),
        };
        if let Some(existing) = self
            .model
            .input_events
            .iter_mut()
            .find(|e| e.name.eq_ignore_ascii_case(&name))
        {
            *existing = event;
        } else {
            self.model.input_events.push(event);
        }
    }

    /// Bind the generic parameter vocabulary most templates share.
    fn bind_generic(&mut self, params: &Params, node: Option<&str>) {
        if let Some(code) = self.param(params, "VISIBILITY_CODE") {
            let target = self.target_node(params, node);
            self.bind_visibility(target.as_deref(), &code);
        }
        if self.param(params, "ANIM_NAME").is_some() {
            self.bind_animation(params);
        }
        if let Some(code) = self.param(params, "UPDATE_CODE") {
            let once = self
                .param(params, "UPDATE_ONCE")
                .is_some_and(|v| v.eq_ignore_ascii_case("true") || v.trim() == "1");
            let frequency = self
                .param(params, "FREQUENCY")
                .and_then(|v| v.trim().parse::<f64>().ok());
            self.model.updates.push(Update {
                expression: code,
                once,
                frequency_hz: frequency,
                label: "behavior update".into(),
            });
        }
        self.bind_mouse(params, node);
    }

    fn stock_template(
        &mut self,
        upper: &str,
        params: &Params,
        node: Option<&str>,
        depth: usize,
    ) -> bool {
        match upper {
            "FBW_AIRBUS_UPDATE_PTU_TEMPLATE" => {
                // The package calls this with no parameters and
                // defines it nowhere; the overhead PTU pushbutton
                // only reads its AUTO and FAULT variables. The
                // PTU transfers pressure between the green and
                // yellow systems when their differential is large.
                // Hydraulic pressure here is one system-wide
                // value, so the differential signal is one engine
                // running without the other. Publish the running
                // state the pushbutton logic and sounds key off;
                // FAULT stays with whatever system model sets it.
                self.model.updates.push(Update {
                    expression: "(L:A32NX_OVHD_HYD_PTU_PB_IS_AUTO, Bool) \
                        (A:GENERAL ENG COMBUSTION:1, Bool) \
                        (A:GENERAL ENG COMBUSTION:2, Bool) != and \
                        (>L:A32NX_HYD_PTU_IS_RUNNING, Bool)"
                        .into(),
                    once: false,
                    frequency_hz: Some(1.0),
                    label: "PTU update".into(),
                });
                true
            }
            "ASOBO_GT_HELPER_SUFFIX_ID_APPENDER" => {
                let mut params = params.clone();
                let id = params.get("ID").cloned().unwrap_or_else(|| "1".into());
                let suffix = if id.trim() == "1" {
                    String::new()
                } else {
                    format!("_{}", id.trim())
                };
                params.insert("SUFFIX_ID".into(), suffix);
                if let Some(target) = self.param(&params, "TEMPLATE_TO_CALL") {
                    self.use_template(&target, &params, node, depth + 1);
                }
                true
            }
            "ASOBO_GT_HELPER_RECURSIVE_ID" => {
                let exit = self.param(params, "EXIT_TEMPLATE");
                let max = self
                    .param(params, "MAX_ID")
                    .and_then(|v| v.trim().parse::<i64>().ok())
                    .unwrap_or(0);
                let first = self
                    .param(params, "FIRST_ID")
                    .and_then(|v| v.trim().parse::<i64>().ok())
                    .unwrap_or(1);
                if let Some(exit) = exit {
                    for id in first..first + max {
                        let mut call = params.clone();
                        call.insert("ID".into(), id.to_string());
                        for slot in 1..=4 {
                            let Some(target) = self.param(params, &format!("PARAM{slot}")) else {
                                continue;
                            };
                            if !truthy(params.get(&format!("PROCESS_PARAM{slot}"))) {
                                continue;
                            }
                            let prefix = self
                                .param(params, &format!("PARAM{slot}_PREFIX"))
                                .unwrap_or_default();
                            let suffix = self
                                .param(params, &format!("PARAM{slot}_SUFFIX"))
                                .unwrap_or_default();
                            let index = if id == 1 && first == 1 {
                                String::new()
                            } else {
                                format!("_{id}")
                            };
                            let source = format!("{prefix}{index}{suffix}");
                            if let Some(value) = params.get(&source.to_ascii_uppercase()) {
                                call.insert(target.to_ascii_uppercase(), substitute(value, params));
                            }
                        }
                        self.use_template(&exit, &call, node, depth + 1);
                    }
                }
                true
            }
            _ if upper.contains("EMISSIVE")
                || upper.contains("TOOLTIP")
                || upper.contains("_FX")
                || upper.contains("LANDING_FX")
                || upper.contains("ANIMTRIGGERS")
                || upper.contains("HIGHLIGHT")
                || upper.contains("CONTACT_POINT") =>
            {
                // Emissive, effects, sound triggers and highlight
                // geometry degrade to off; visibility and mouse
                // parameters still bind.
                if let Some(code) = self.param(params, "VISIBILITY_CODE") {
                    let target = self.target_node(params, node);
                    self.bind_visibility(target.as_deref(), &code);
                }
                self.bind_mouse(params, node);
                true
            }
            _ if upper.starts_with("ASOBO_") => {
                self.bind_stock_asobo(upper, params, node);
                true
            }
            _ => false,
        }
    }

    fn bind_stock_asobo(&mut self, upper: &str, params: &Params, node: Option<&str>) {
        // Handling and gear templates name their animations
        // through suffixed parameters.
        let mut handled = false;
        for key in [
            "ANIM_NAME",
            "ANIM_NAME_LEFT",
            "ANIM_NAME_RIGHT",
            "ANIM_NAME_TRIM",
            "ANIM_NAME_KNOB",
            "ANIM_NAME_BUTTON",
            "ANIM_NAME_SWITCH",
            "ANIM_NAME_PUSHPULL",
            "ANIM_NAME_LEVER",
            "ANIM_NAME_PUSH",
            "ANIM_NAME_PULL",
            "ANIM_NAME_YOKE_X",
            "ANIM_NAME_YOKE_Y",
            "ALT_ANIM_NAME",
        ] {
            if let Some(name) = self.param(params, key) {
                let mut call = params.clone();
                call.insert("ANIM_NAME".into(), name);
                if key == "ANIM_NAME_KNOB"
                    && let Some(code) = self.param(params, "OVERRIDE_ANIM_CODE")
                {
                    call.insert("ANIM_CODE".into(), code);
                }
                if key == "ANIM_NAME_PULL" {
                    if let Some(code) = self.param(params, "OVERRIDE_PULL_ANIM_CODE") {
                        call.insert("ANIM_CODE".into(), code);
                    }
                    if let Some(length) = self.param(params, "ANIM_LENGTH_PULL") {
                        call.insert("ANIM_LENGTH".into(), length);
                    }
                }
                self.bind_animation(&call);
                handled = true;
            }
        }
        // Propeller and turbine still/slow/blurred visibility.
        for (key, code) in [
            (
                "STILL_NODE_ID",
                "(A:PROP RPM:1, rpm) 60 < (A:TURB ENG N1:1, percent) 7 < and",
            ),
            (
                "SLOW_NODE_ID",
                "(A:PROP RPM:1, rpm) 60 >= (A:PROP RPM:1, rpm) 400 < and",
            ),
            ("PROP_BLURRED_NODE_ID", "(A:PROP RPM:1, rpm) 400 >="),
            ("CONE_BLURRED_NODE_ID", "(A:PROP RPM:1, rpm) 400 >="),
            ("PROP_SIDE_BLURRED_NODE_ID", "(A:PROP RPM:1, rpm) 400 >="),
            ("FROSTED_BLURRED_NODE_ID", "(A:PROP RPM:1, rpm) 400 >="),
            ("FROSTED_STILL_NODE_ID", "(A:PROP RPM:1, rpm) 60 <"),
            (
                "FROSTED_SLOW_NODE_ID",
                "(A:PROP RPM:1, rpm) 60 >= (A:PROP RPM:1, rpm) 400 < and",
            ),
        ] {
            if (upper.contains("PROPELLER") || upper.contains("TURBINE"))
                && let Some(target) = self.param(params, key)
            {
                self.bind_visibility(Some(&target), code);
                handled = true;
            }
        }
        if upper.contains("GEAR") && upper.contains("TIRE") {
            for (key, code) in [
                ("NODE_ID_STILL", "(A:GROUND VELOCITY, knots) 20 <"),
                ("NODE_ID_BLURRED", "(A:GROUND VELOCITY, knots) 20 >="),
            ] {
                if let Some(target) = self.param(params, key) {
                    self.bind_visibility(Some(&target), code);
                    handled = true;
                }
            }
        }
        if !handled || self.param(params, "VISIBILITY_CODE").is_some() {
            self.bind_generic(params, node);
        } else {
            if let Some(code) = self.param(params, "UPDATE_CODE") {
                self.model.updates.push(Update {
                    expression: code,
                    once: self
                        .param(params, "UPDATE_ONCE")
                        .is_some_and(|v| v.eq_ignore_ascii_case("true") || v.trim() == "1"),
                    frequency_hz: self
                        .param(params, "FREQUENCY")
                        .and_then(|v| v.trim().parse::<f64>().ok()),
                    label: "behavior update".into(),
                });
            }
            self.bind_mouse(params, node);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::animation::Animation;
    use glam::Mat4;

    fn model() -> Model {
        Model {
            compat: Default::default(),
            nodes: vec![
                crate::Node {
                    name: "GEAR".into(),
                    parent: None,
                    transform: Mat4::IDENTITY,
                    animation: Some(0),
                    visibility: None,
                    visibility_all: vec![],
                },
                crate::Node {
                    name: "CONE".into(),
                    parent: None,
                    transform: Mat4::IDENTITY,
                    animation: None,
                    visibility: None,
                    visibility_all: vec![],
                },
            ],
            materials: vec![],
            lods: vec![],
            animations: vec![
                Animation {
                    name: "c_gear".into(),
                    length: 100.0,
                    kind: "MSFS".into(),
                    parameters: String::new(),
                    source: None,
                    tracks: vec![],
                    absolute: true,
                    wrap: false,
                    delta: false,
                },
                Animation {
                    name: "PUSH_TEST".into(),
                    length: 100.0,
                    kind: "MSFS".into(),
                    parameters: String::new(),
                    source: None,
                    tracks: vec![],
                    absolute: true,
                    wrap: false,
                    delta: false,
                },
            ],
            visibility: vec![],
            mouse_rectangles: vec![],
            effects: vec![],
            updates: vec![],
            input_events: vec![],
            behavior_diagnostics: vec![],
        }
    }

    #[test]
    fn expands_templates_conditions_and_stock_primitives() {
        let dir = tempfile::tempdir().unwrap();
        let defs = dir.path().join("ModelBehaviorDefs/Test");
        std::fs::create_dir_all(&defs).unwrap();
        std::fs::write(
            defs.join("Defs.xml"),
            r#"<ModelBehaviors>
              <Template Name="Cone_Template">
                <DefaultTemplateParameters><ENABLED>0</ENABLED></DefaultTemplateParameters>
                <Component ID="cone" Node="CONE">
                  <UseTemplate Name="ASOBO_GT_Visibility_Code">
                    <VISIBILITY_CODE>(L:CONES, bool) #ENABLED# and</VISIBILITY_CODE>
                  </UseTemplate>
                </Component>
              </Template>
              <Template Name="Button_Template">
                <Parameters Type="Default">
                  <ANIM_NAME>#NODE_ID#</ANIM_NAME>
                  <ANIM_LENGTH>100</ANIM_LENGTH>
                </Parameters>
                <UseTemplate Name="ASOBO_GT_Push_Button">
                  <DOWN_STATE_CODE><!-- pressed state -->(L:PRESSED, bool)</DOWN_STATE_CODE>
                </UseTemplate>
              </Template>
            </ModelBehaviors>"#,
        )
        .unwrap();
        let info = dir.path().join("model.xml");
        std::fs::write(
            &info,
            r#"<ModelInfo><LODS/><Behaviors>
              <Include ModelBehaviorFile="Test\Defs.xml"/>
              <Include ModelBehaviorFile="Asobo\Common.xml"/>
              <Component ID="GEARS">
                <UseTemplate Name="ASOBO_GEAR_Center_Template">
                  <ANIM_NAME>c_gear</ANIM_NAME><ANIM_LENGTH>160</ANIM_LENGTH>
                </UseTemplate>
                <UseTemplate Name="Cone_Template"><ENABLED>1</ENABLED></UseTemplate>
                <UseTemplate Name="Button_Template"><NODE_ID>PUSH_TEST</NODE_ID></UseTemplate>
                <UseTemplate Name="ASOBO_GT_Update">
                  <UPDATE_ONCE>True</UPDATE_ONCE>
                  <UPDATE_CODE>1 (&gt;L:READY, bool)</UPDATE_CODE>
                </UseTemplate>
                <UseInputEvent ID="TEST">
                  <IE_NAME>SWITCH</IE_NAME>
                  <SET_CODE>p0 (&gt;L:TEST_SWITCH, enum)</SET_CODE>
                </UseInputEvent>
              </Component>
            </Behaviors></ModelInfo>"#,
        )
        .unwrap();
        let behavior = Behavior::load(dir.path(), &info).unwrap();
        let mut model = model();
        behavior.apply(&mut model);
        assert_eq!(model.visibility.len(), 1);
        assert_eq!(model.nodes[1].visibility, Some(0));
        assert_eq!(model.animations[0].length, 160.0);
        assert!(model.animations[0].source.is_some());
        // Parameters Type="Default" supplies ANIM_NAME from
        // NODE_ID, the stock push button frame is its down
        // state, and the XML comment is not a calculator token.
        match &model.animations[1].source {
            Some(Source::Code { expression, .. }) => {
                assert_eq!(expression, "(L:PRESSED, bool) 100 *");
            }
            _ => panic!("button animation not bound"),
        }
        assert_eq!(model.updates.len(), 1);
        assert!(model.updates[0].once);
        assert_eq!(model.input_events.len(), 1);
        assert_eq!(model.input_events[0].name, "TEST_SWITCH");
        assert!(
            model
                .behavior_diagnostics
                .iter()
                .any(|d| d.contains("Asobo"))
        );
    }

    struct Vars(HashMap<String, f64>);

    impl esp_script::Host for Vars {
        fn read(
            &mut self,
            reference: &esp_script::Reference,
        ) -> Result<esp_script::Value, esp_script::Error> {
            Ok(esp_script::Value::Number(
                self.0.get(&reference.name).copied().unwrap_or(0.0),
            ))
        }
        fn write(
            &mut self,
            reference: &esp_script::Reference,
            value: esp_script::Value,
        ) -> Result<(), esp_script::Error> {
            self.0.insert(reference.name.clone(), value.number()?);
            Ok(())
        }
    }

    fn evaluate(expression: &str, vars: &[(&str, f64)]) -> Vars {
        let mut host = Vars(
            vars.iter()
                .map(|(name, value)| (name.to_string(), *value))
                .collect(),
        );
        esp_script::Program::compile(expression)
            .unwrap()
            .evaluate(&mut host)
            .unwrap();
        host
    }

    fn anim_expression(model: &Model, index: usize) -> String {
        match &model.animations[index].source {
            Some(Source::Code { expression, .. }) => expression.clone(),
            _ => panic!("animation {index} not bound"),
        }
    }

    #[test]
    fn multi_state_switch_frame_evaluates_without_underflow() {
        // Three and four state switches build their frame from
        // STATE tests; the generated RPN must sum in postfix.
        let dir = tempfile::tempdir().unwrap();
        let info = dir.path().join("model.xml");
        std::fs::write(
            &info,
            r#"<ModelInfo><LODS/><Behaviors>
              <Component ID="SWITCHES">
                <UseTemplate Name="ASOBO_GT_Switch_3States">
                  <ANIM_NAME>c_gear</ANIM_NAME>
                  <STATE0_TEST>(L:POS, enum) 0 ==</STATE0_TEST>
                  <STATE1_TEST>(L:POS, enum) 1 ==</STATE1_TEST>
                  <STATE2_TEST>(L:POS, enum) 2 ==</STATE2_TEST>
                </UseTemplate>
                <UseTemplate Name="ASOBO_GT_Switch_XStates">
                  <ANIM_NAME>PUSH_TEST</ANIM_NAME>
                  <STATE0_TEST>(L:POS, enum) 0 ==</STATE0_TEST>
                  <STATE1_TEST>(L:POS, enum) 1 ==</STATE1_TEST>
                  <STATE2_TEST>(L:POS, enum) 2 ==</STATE2_TEST>
                  <STATE3_TEST>(L:POS, enum) 3 ==</STATE3_TEST>
                </UseTemplate>
              </Component>
            </Behaviors></ModelInfo>"#,
        )
        .unwrap();
        let behavior = Behavior::load(dir.path(), &info).unwrap();
        let mut model = model();
        behavior.apply(&mut model);
        let three = anim_expression(&model, 0);
        for (pos, frame) in [(0.0, 0.0), (1.0, 50.0), (2.0, 100.0)] {
            let value = esp_script::Program::compile(&three)
                .unwrap()
                .evaluate(&mut Vars(HashMap::from([("POS".into(), pos)])))
                .unwrap()
                .unwrap()
                .number()
                .unwrap();
            assert_eq!(value, frame, "pos {pos}");
        }
        let four = anim_expression(&model, 1);
        let value = esp_script::Program::compile(&four)
            .unwrap()
            .evaluate(&mut Vars(HashMap::from([("POS".into(), 3.0)])))
            .unwrap()
            .unwrap()
            .number()
            .unwrap();
        assert!((value - 100.0).abs() < 1e-9, "four state frame {value}");
    }

    #[test]
    fn ptu_template_publishes_running_state() {
        let dir = tempfile::tempdir().unwrap();
        let info = dir.path().join("model.xml");
        std::fs::write(
            &info,
            r#"<ModelInfo><LODS/><Behaviors>
              <Component ID="ENGINE">
                <UseTemplate Name="FBW_AIRBUS_Update_PTU_Template"></UseTemplate>
              </Component>
            </Behaviors></ModelInfo>"#,
        )
        .unwrap();
        let behavior = Behavior::load(dir.path(), &info).unwrap();
        let mut model = model();
        behavior.apply(&mut model);
        assert!(
            !model
                .behavior_diagnostics
                .iter()
                .any(|d| d.contains("not implemented")),
            "{:?}",
            model.behavior_diagnostics
        );
        assert_eq!(model.updates.len(), 1);
        let code = &model.updates[0].expression;
        let running = |auto: f64, eng1: f64, eng2: f64| {
            evaluate(
                code,
                &[
                    ("A32NX_OVHD_HYD_PTU_PB_IS_AUTO", auto),
                    ("GENERAL ENG COMBUSTION:1", eng1),
                    ("GENERAL ENG COMBUSTION:2", eng2),
                ],
            )
            .0["A32NX_HYD_PTU_IS_RUNNING"]
        };
        assert_eq!(running(1.0, 1.0, 0.0), 1.0);
        assert_eq!(running(1.0, 0.0, 1.0), 1.0);
        assert_eq!(running(1.0, 1.0, 1.0), 0.0);
        assert_eq!(running(1.0, 0.0, 0.0), 0.0);
        assert_eq!(running(0.0, 1.0, 0.0), 0.0);
    }
}
