//! HTML/CSS/JS glass cockpit instruments on QuickJS.
//!
//! MSFS runs these in Coherent GT, a full web engine. This host
//! implements the instrument-facing surface honestly at subset
//! scale: template HTML, linked CSS, script imports resolved in
//! the package VFS, a DOM with getElementById/querySelector,
//! textContent/innerHTML/style mutation, canvas 2D, timers,
//! mouse clicks, BaseInstrument/registerInstrument lifecycle and
//! the SimVar bridge. Simple instruments light up and respond.
//! Avionics Framework displays need a real web engine; their
//! script errors are reported by name instead of faked.

use crate::{Canvas, VarBank, VarStore, VarValue};
use anyhow::{Context, Result};
use rquickjs::{Context as JsContext, Function, Runtime};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[derive(Debug, Clone, Default)]
pub struct Node {
    pub tag: String,
    pub id: String,
    pub classes: Vec<String>,
    pub text: String,
    pub style: HashMap<String, String>,
    pub children: Vec<Node>,
    pub attrs: HashMap<String, String>,
}

#[derive(Debug, Clone)]
enum DrawOp {
    FillRect(f32, f32, f32, f32, [u8; 4]),
    StrokeRect(f32, f32, f32, f32, [u8; 4]),
    Text(f32, f32, f32, [u8; 4], String),
    Line(f32, f32, f32, f32, f32, [u8; 4]),
    Circle(f32, f32, f32, [u8; 4]),
}

struct Dom {
    package: PathBuf,
    html_path: PathBuf,
    root: Node,
    css: Vec<(String, HashMap<String, String>)>,
    canvas_ops: HashMap<String, Vec<DrawOp>>,
    boxes: Vec<(String, f32, f32, f32, f32)>,
    log: Vec<String>,
}

impl Dom {
    fn find_mut<'a>(node: &'a mut Node, id: &str) -> Option<&'a mut Node> {
        if node.id == id {
            return Some(node);
        }
        node.children
            .iter_mut()
            .find_map(|child| Self::find_mut(child, id))
    }

    fn find<'a>(node: &'a Node, selector: &str) -> Option<&'a Node> {
        let matches = if let Some(id) = selector.strip_prefix('#') {
            node.id == id
        } else if let Some(class) = selector.strip_prefix('.') {
            node.classes.iter().any(|known| known == class)
        } else {
            node.tag == selector.to_ascii_lowercase()
        };
        if matches {
            return Some(node);
        }
        node.children
            .iter()
            .find_map(|child| Self::find(child, selector))
    }
}

pub struct HtmlInstrument {
    _runtime: Runtime,
    context: JsContext,
    dom: Rc<RefCell<Dom>>,
    pub bank: Rc<RefCell<VarBank>>,
    pub canvas: Canvas,
    pub report: Vec<String>,
    time: f64,
}

impl HtmlInstrument {
    /// Load one instrument HTML file from a package. `package` is
    /// the package root; VFS-absolute script and style paths
    /// resolve under its html_ui folder, as in MSFS.
    pub fn load(package: &Path, html_path: &Path, width: u32, height: u32) -> Result<Self> {
        let html = std::fs::read_to_string(html_path)
            .with_context(|| format!("read {}", html_path.display()))?;
        Self::from_html(package, html_path, &html, width, height)
    }

    pub fn from_html(
        package: &Path,
        html_path: &Path,
        html: &str,
        width: u32,
        height: u32,
    ) -> Result<Self> {
        let mut report = Vec::new();
        let (body, styles, scripts) = split_html(html);
        let root = parse_nodes(&body).into_iter().next().unwrap_or(Node {
            tag: "div".into(),
            id: "root".into(),
            ..Default::default()
        });
        let mut css = Vec::new();
        for href in &styles {
            match resolve(package, html_path, href)
                .and_then(|path| std::fs::read_to_string(path).ok())
            {
                Some(text) => {
                    css.extend(parse_css(&text));
                    report.push(format!("css loaded {href}"));
                }
                None => report.push(format!("css missing {href}")),
            }
        }
        let dom = Rc::new(RefCell::new(Dom {
            package: package.to_path_buf(),
            html_path: html_path.to_path_buf(),
            root,
            css,
            canvas_ops: HashMap::new(),
            boxes: Vec::new(),
            log: Vec::new(),
        }));
        let bank = Rc::new(RefCell::new(VarBank::new()));
        let runtime = Runtime::new()?;
        runtime.set_memory_limit(128 * 1024 * 1024);
        let context = JsContext::full(&runtime)?;
        let mut instrument = Self {
            _runtime: runtime,
            context,
            dom,
            bank,
            canvas: Canvas::new(width.max(1), height.max(1)),
            report,
            time: 0.0,
        };
        instrument.install_bridge()?;
        instrument.eval(SHIM, "openesp-shim")?;
        for script in &scripts {
            if let Some(code) = script.strip_prefix("inline:") {
                match instrument.eval(code, "inline script") {
                    Ok(()) => instrument.report.push("inline script loaded".into()),
                    Err(error) => instrument
                        .report
                        .push(format!("inline script failed: {error}")),
                }
                continue;
            }
            match resolve(package, html_path, script)
                .and_then(|path| std::fs::read_to_string(&path).ok().map(|text| (path, text)))
            {
                Some((_path, text)) => match instrument.eval(&text, script) {
                    Ok(()) => instrument.report.push(format!("script loaded {script}")),
                    Err(error) => instrument
                        .report
                        .push(format!("script failed {script}: {error}")),
                },
                None => instrument.report.push(format!("script missing {script}")),
            }
        }
        instrument.eval(
            "if (typeof __openespStart === 'function') __openespStart();",
            "start",
        )?;
        Ok(instrument)
    }

    fn install_bridge(&mut self) -> Result<()> {
        let dom = self.dom.clone();
        let bank = self.bank.clone();
        self.context.with(|ctx| -> Result<()> {
            let host = Function::new(
                ctx.clone(),
                move |op: String, a: String, b: String, c: String| -> String {
                    host_op(&dom, &bank, &op, &a, &b, &c)
                },
            )?;
            ctx.globals().set("__host", host)?;
            Ok(())
        })
    }

    fn eval_string(&mut self, code: &str) -> Option<String> {
        self.context.with(|ctx| ctx.eval::<String, _>(code).ok())
    }

    fn eval(&mut self, code: &str, name: &str) -> Result<()> {
        self.context.with(|ctx| -> Result<()> {
            ctx.eval::<(), _>(code)
                .map_err(|error| anyhow::anyhow!("{name}: {}", js_error(&ctx, error)))?;
            Ok(())
        })
    }

    pub fn update(&mut self, dt: f64) -> Result<()> {
        self.time += dt;
        let code = format!(
            "if (typeof __openespUpdate === 'function') __openespUpdate({});",
            dt * 1000.0
        );
        self.eval(&code, "update")?;
        self.render();
        self.draw_js_tree();
        Ok(())
    }

    pub fn mouse(&mut self, x: f32, y: f32) -> Result<bool> {
        let hit = self
            .dom
            .borrow()
            .boxes
            .iter()
            .rev()
            .find(|(_, bx, by, bw, bh)| x >= *bx && x < bx + bw && y >= *by && y < by + bh)
            .map(|(id, ..)| id.clone());
        let Some(id) = hit else {
            return Ok(false);
        };
        let code = format!(
            "if (typeof __openespClick === 'function') __openespClick({});",
            js_string(&id)
        );
        self.eval(&code, "click")?;
        self.render();
        self.draw_js_tree();
        Ok(true)
    }

    pub fn render(&mut self) {
        let mut dom = self.dom.borrow_mut();
        dom.boxes.clear();
        self.canvas.clear([0, 0, 0, 255]);
        let root = dom.root.clone();
        let css = dom.css.clone();
        let ops = dom.canvas_ops.clone();
        let mut boxes = Vec::new();
        layout(
            &root,
            &css,
            &ops,
            0.0,
            0.0,
            self.canvas.width as f32,
            self.canvas.height as f32,
            16.0,
            [255, 255, 255, 255],
            &mut self.canvas,
            &mut boxes,
        );
        dom.boxes = boxes;
    }

    /// Draw the JS-built DOM tree (FSComponent and friends build
    /// SVG/div trees with createElement/appendChild rather than
    /// template HTML). Serialized from the shim each frame.
    fn draw_js_tree(&mut self) {
        let Some(json) = self
            .eval_string("typeof __openespSerialize === 'function' ? __openespSerialize() : '[]'")
        else {
            return;
        };
        let Ok(roots) = serde_json::from_str::<serde_json::Value>(&json) else {
            return;
        };
        let Some(roots) = roots.as_array() else {
            return;
        };
        let (w, h) = (self.canvas.width as f32, self.canvas.height as f32);
        let css = self.dom.borrow().css.clone();
        for root in roots {
            draw_node(
                root,
                &mut self.canvas,
                Transform::identity(),
                w,
                h,
                [255, 255, 255, 255],
                16.0,
                &css,
                &[],
            );
        }
    }

    pub fn log(&self) -> Vec<String> {
        let mut log = self.report.clone();
        log.extend(self.dom.borrow().log.clone());
        log.extend(self.bank.borrow().logs.clone());
        log
    }
}

fn js_error(ctx: &rquickjs::Ctx<'_>, error: rquickjs::Error) -> String {
    let exception = ctx.catch();
    if let Some(object) = exception.as_object()
        && let Ok(message) = object.get::<_, String>("message")
    {
        return message;
    }
    if let Ok(text) = exception.get::<String>() {
        return text;
    }
    error.to_string()
}

fn js_string(text: &str) -> String {
    format!("{:?}", text)
}

fn host_op(
    dom: &Rc<RefCell<Dom>>,
    bank: &Rc<RefCell<VarBank>>,
    op: &str,
    a: &str,
    b: &str,
    c: &str,
) -> String {
    match op {
        "getVar" => {
            let (category, name) = split_var(a);
            bank.borrow_mut()
                .get(category, &name, Some(b))
                .map(|value| match value {
                    VarValue::Number(number) => number.to_string(),
                    VarValue::Text(text) => text,
                })
                .unwrap_or_else(|| "0".into())
        }
        "setVar" => {
            let (category, name) = split_var(a);
            let value = c
                .parse::<f64>()
                .map(VarValue::Number)
                .unwrap_or_else(|_| VarValue::Text(c.to_owned()));
            bank.borrow_mut().set(category, &name, Some(b), value);
            String::new()
        }
        "event" => {
            bank.borrow_mut().event(a, b.parse().unwrap_or(0.0));
            String::new()
        }
        "commbus" => {
            bank.borrow_mut()
                .commbus
                .push((a.to_owned(), b.as_bytes().to_vec()));
            String::new()
        }
        "log" => {
            dom.borrow_mut().log.push(a.to_owned());
            String::new()
        }
        "getText" => {
            let dom = dom.borrow();
            Dom::find(&dom.root, &format!("#{a}"))
                .map(node_text)
                .unwrap_or_default()
        }
        "setText" => {
            let mut dom = dom.borrow_mut();
            if let Some(node) = Dom::find_mut(&mut dom.root, a) {
                node.text = b.to_owned();
                node.children.clear();
            }
            String::new()
        }
        "setHtml" => {
            let mut dom = dom.borrow_mut();
            if let Some(node) = Dom::find_mut(&mut dom.root, a) {
                node.children = parse_nodes(b);
                node.text.clear();
            }
            String::new()
        }
        "setStyle" => {
            let mut dom = dom.borrow_mut();
            if let Some(node) = Dom::find_mut(&mut dom.root, a) {
                node.style.insert(b.to_owned(), c.to_owned());
            }
            String::new()
        }
        "getStyle" => {
            let dom = dom.borrow();
            Dom::find(&dom.root, &format!("#{a}"))
                .and_then(|node| node.style.get(b).cloned())
                .unwrap_or_default()
        }
        "setAttr" => {
            let mut dom = dom.borrow_mut();
            if let Some(node) = Dom::find_mut(&mut dom.root, a) {
                node.attrs.insert(b.to_owned(), c.to_owned());
            }
            String::new()
        }
        "canvas" => {
            let mut dom = dom.borrow_mut();
            let ops = dom.canvas_ops.entry(a.to_owned()).or_default();
            if b == "clear" {
                ops.clear();
            } else if let Some(draw) = parse_draw_op(b, c) {
                ops.push(draw);
            }
            String::new()
        }
        "include" => {
            let dom = dom.borrow();
            resolve(&dom.package, &dom.html_path, a)
                .and_then(|path| std::fs::read_to_string(path).ok())
                .unwrap_or_default()
        }
        "query" => {
            let dom = dom.borrow();
            Dom::find(&dom.root, a)
                .map(|node| node.id.clone())
                .unwrap_or_default()
        }
        _ => String::new(),
    }
}

fn split_var(name: &str) -> (char, String) {
    let trimmed = name.trim();
    if let Some((category, rest)) = trimmed.split_once(':')
        && category.len() == 1
    {
        return (category.chars().next().unwrap(), rest.to_owned());
    }
    ('A', trimmed.to_owned())
}

fn node_text(node: &Node) -> String {
    let mut text = node.text.clone();
    for child in &node.children {
        text.push_str(&node_text(child));
    }
    text
}

fn parse_draw_op(kind: &str, args: &str) -> Option<DrawOp> {
    let parts: Vec<&str> = args.split('|').collect();
    let num = |index: usize| {
        parts
            .get(index)
            .and_then(|part| part.parse().ok())
            .unwrap_or(0.0)
    };
    let color = parse_color(parts.last().copied().unwrap_or("#fff"));
    Some(match kind {
        "fillRect" => DrawOp::FillRect(num(0), num(1), num(2), num(3), color),
        "strokeRect" => DrawOp::StrokeRect(num(0), num(1), num(2), num(3), color),
        "fillText" => DrawOp::Text(
            num(1),
            num(2),
            num(3),
            color,
            parts.first().copied().unwrap_or_default().to_owned(),
        ),
        "line" => DrawOp::Line(num(0), num(1), num(2), num(3), num(4), color),
        "arc" => DrawOp::Circle(num(0), num(1), num(2), color),
        _ => return None,
    })
}

pub fn parse_color(text: &str) -> [u8; 4] {
    let text = text.trim().to_ascii_lowercase();
    let named = match text.as_str() {
        "black" => Some([0, 0, 0, 255]),
        "white" => Some([255, 255, 255, 255]),
        "red" => Some([255, 0, 0, 255]),
        "green" => Some([0, 200, 0, 255]),
        "lime" => Some([0, 255, 0, 255]),
        "blue" => Some([0, 0, 255, 255]),
        "cyan" => Some([0, 255, 255, 255]),
        "magenta" => Some([255, 0, 255, 255]),
        "yellow" => Some([255, 255, 0, 255]),
        "orange" => Some([255, 140, 0, 255]),
        "grey" | "gray" => Some([128, 128, 128, 255]),
        "transparent" => Some([0, 0, 0, 0]),
        _ => None,
    };
    if let Some(color) = named {
        return color;
    }
    if let Some(hex) = text.strip_prefix('#') {
        let value = u32::from_str_radix(hex, 16).unwrap_or(0);
        return match hex.len() {
            3 => [
                ((value >> 8) & 0xf) as u8 * 17,
                ((value >> 4) & 0xf) as u8 * 17,
                (value & 0xf) as u8 * 17,
                255,
            ],
            6 => [(value >> 16) as u8, (value >> 8) as u8, value as u8, 255],
            8 => [
                (value >> 24) as u8,
                (value >> 16) as u8,
                (value >> 8) as u8,
                value as u8,
            ],
            _ => [255, 255, 255, 255],
        };
    }
    if let Some(inner) = text
        .strip_prefix("rgb")
        .and_then(|rest| rest.trim_start_matches('a').strip_prefix('('))
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let parts: Vec<f32> = inner
            .split(',')
            .filter_map(|part| part.trim().parse().ok())
            .collect();
        if parts.len() >= 3 {
            return [
                parts[0] as u8,
                parts[1] as u8,
                parts[2] as u8,
                if parts.len() > 3 {
                    (parts[3] * 255.0) as u8
                } else {
                    255
                },
            ];
        }
    }
    [255, 255, 255, 255]
}

fn resolve(package: &Path, html_path: &Path, href: &str) -> Option<PathBuf> {
    let clean = href.split(['?', '#']).next().unwrap_or(href);
    let candidates = if let Some(rest) = clean.strip_prefix('/') {
        vec![
            package.join("html_ui").join(rest),
            package.join(rest),
            package.join("html_ui/Pages").join(rest),
        ]
    } else {
        vec![
            html_path.parent().unwrap_or(package).join(clean),
            package
                .join("html_ui/Pages/VCockpit/Instruments")
                .join(clean),
            package.join(clean),
        ]
    };
    candidates.into_iter().find(|path| path.is_file())
}

/// Split an MSFS instrument HTML file into template body, linked
/// stylesheets and script imports, in document order.
fn split_html(html: &str) -> (String, Vec<String>, Vec<String>) {
    let mut styles = Vec::new();
    let mut scripts = Vec::new();
    let mut body = String::new();
    let lower = html.to_ascii_lowercase();
    let mut index = 0usize;
    while index < html.len() {
        let Some(tag_start) = lower[index..].find('<').map(|offset| index + offset) else {
            body.push_str(&html[index..]);
            break;
        };
        body.push_str(&html[index..tag_start]);
        let Some(tag_end) = html[tag_start..].find('>').map(|offset| tag_start + offset) else {
            break;
        };
        let tag = &html[tag_start..=tag_end];
        let tag_lower = tag.to_ascii_lowercase();
        if tag_lower.starts_with("<link") {
            if let Some(href) = attr(tag, "href") {
                styles.push(href);
            }
            index = tag_end + 1;
        } else if tag_lower.starts_with("<script") {
            let close = lower[tag_end..]
                .find("</script>")
                .map(|offset| tag_end + offset)
                .unwrap_or(html.len());
            let inner = &html[tag_end + 1..close];
            if let Some(import) = attr(tag, "import-script") {
                scripts.push(import);
            } else if let Some(src) = attr(tag, "src") {
                scripts.push(src);
            } else if tag_lower.contains("text/html") {
                body.push_str(inner);
            } else if !inner.trim().is_empty() {
                scripts.push(format!("inline:{}", inner));
            }
            index = (close + 9).min(html.len());
        } else {
            body.push_str(tag);
            index = tag_end + 1;
        }
    }
    (body, styles, scripts)
}

fn attr(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let start = lower.find(&format!("{name}="))? + name.len() + 1;
    let rest = &tag[start..];
    let quote = rest.chars().next()?;
    if quote == '"' || quote == '\'' {
        let end = rest[1..].find(quote)? + 1;
        Some(rest[1..end].to_owned())
    } else {
        Some(
            rest.split_whitespace()
                .next()
                .unwrap_or_default()
                .trim_end_matches('>')
                .to_owned(),
        )
    }
}

/// Minimal HTML parser: elements, attributes, text. Enough for
/// instrument templates; not a browser.
pub fn parse_nodes(html: &str) -> Vec<Node> {
    let mut stack: Vec<Node> = vec![Node {
        tag: "#root".into(),
        ..Default::default()
    }];
    let mut index = 0usize;
    while index < html.len() {
        if html[index..].starts_with("<!--") {
            index = html[index..]
                .find("-->")
                .map(|offset| index + offset + 3)
                .unwrap_or(html.len());
            continue;
        }
        if html[index..].starts_with('<') {
            let Some(end) = html[index..].find('>').map(|offset| index + offset) else {
                break;
            };
            let tag_text = &html[index + 1..end];
            if let Some(name) = tag_text.strip_prefix('/') {
                let name = name.trim().to_ascii_lowercase();
                while stack.len() > 1 {
                    let node = stack.pop().unwrap();
                    let done = node.tag == name;
                    stack.last_mut().unwrap().children.push(node);
                    if done {
                        break;
                    }
                }
            } else {
                let self_closing = tag_text.ends_with('/');
                let mut parts = tag_text
                    .trim_end_matches('/')
                    .splitn(2, char::is_whitespace);
                let name = parts.next().unwrap_or_default().to_ascii_lowercase();
                if !name.is_empty() && !name.starts_with('!') {
                    let attrs_text = parts.next().unwrap_or_default();
                    let mut node = Node {
                        tag: name.clone(),
                        ..Default::default()
                    };
                    for attr_name in ["id", "class", "style", "width", "height", "src"] {
                        if let Some(value) = attr(&format!("<x {attrs_text}>"), attr_name) {
                            node.attrs.insert(attr_name.to_owned(), value);
                        }
                    }
                    node.id = node.attrs.get("id").cloned().unwrap_or_default();
                    node.classes = node
                        .attrs
                        .get("class")
                        .map(|class| class.split_whitespace().map(str::to_owned).collect())
                        .unwrap_or_default();
                    if let Some(style) = node.attrs.get("style").cloned() {
                        node.style = parse_declarations(&style);
                    }
                    if self_closing || matches!(name.as_str(), "br" | "img" | "input" | "hr") {
                        stack.last_mut().unwrap().children.push(node);
                    } else {
                        stack.push(node);
                    }
                }
            }
            index = end + 1;
        } else {
            let end = html[index..]
                .find('<')
                .map(|offset| index + offset)
                .unwrap_or(html.len());
            let text = html[index..end].trim();
            if !text.is_empty() {
                stack.last_mut().unwrap().text.push_str(text);
                stack.last_mut().unwrap().text.push(' ');
            }
            index = end;
        }
    }
    while stack.len() > 1 {
        let node = stack.pop().unwrap();
        stack.last_mut().unwrap().children.push(node);
    }
    stack.pop().unwrap().children
}

fn parse_declarations(text: &str) -> HashMap<String, String> {
    text.split(';')
        .filter_map(|decl| decl.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
        .collect()
}

fn parse_css(text: &str) -> Vec<(String, HashMap<String, String>)> {
    let mut rules = Vec::new();
    for chunk in text.split('}') {
        if let Some((selector, decls)) = chunk.split_once('{') {
            let selector = selector
                .rsplit([';', '}'])
                .next()
                .unwrap_or(selector)
                .trim()
                .to_owned();
            if !selector.is_empty() && !selector.starts_with('@') {
                rules.push((selector, parse_declarations(decls)));
            }
        }
    }
    rules
}

fn style_for(node: &Node, css: &[(String, HashMap<String, String>)]) -> HashMap<String, String> {
    let mut style = HashMap::new();
    for (selector, decls) in css {
        for part in selector.split(',') {
            let part = part.trim();
            let last = part.split_whitespace().last().unwrap_or(part);
            let matches = if let Some(id) = last.strip_prefix('#') {
                node.id == id
            } else if let Some(class) = last.strip_prefix('.') {
                node.classes.iter().any(|known| known == class)
            } else if let Some((tag, class)) = last.split_once('.') {
                node.tag == tag && node.classes.iter().any(|known| known == class)
            } else {
                node.tag == last
            };
            if matches {
                style.extend(decls.clone());
            }
        }
    }
    style.extend(node.style.clone());
    style
}

fn px(value: Option<&String>, parent: f32) -> Option<f32> {
    let value = value?.trim();
    if let Some(percent) = value.strip_suffix('%') {
        percent
            .parse::<f32>()
            .ok()
            .map(|number| parent * number / 100.0)
    } else {
        value
            .trim_end_matches("px")
            .trim_end_matches("vh")
            .trim_end_matches("vw")
            .parse()
            .ok()
    }
}

#[allow(clippy::too_many_arguments)]
fn layout(
    node: &Node,
    css: &[(String, HashMap<String, String>)],
    ops: &HashMap<String, Vec<DrawOp>>,
    x: f32,
    y: f32,
    parent_w: f32,
    parent_h: f32,
    font_size: f32,
    color: [u8; 4],
    canvas: &mut Canvas,
    boxes: &mut Vec<(String, f32, f32, f32, f32)>,
) -> f32 {
    let style = style_for(node, css);
    if style.get("display").is_some_and(|value| value == "none") {
        return 0.0;
    }
    let font_size = px(style.get("font-size"), parent_h).unwrap_or(font_size);
    let color = style
        .get("color")
        .map(|value| parse_color(value))
        .unwrap_or(color);
    let absolute = style
        .get("position")
        .is_some_and(|value| value == "absolute" || value == "fixed");
    let node_x = if absolute {
        x + px(style.get("left"), parent_w).unwrap_or(0.0)
    } else {
        x
    };
    let node_y = if absolute {
        y + px(style.get("top"), parent_h).unwrap_or(0.0)
    } else {
        y
    };
    let width = px(style.get("width"), parent_w)
        .or_else(|| node.attrs.get("width").and_then(|value| value.parse().ok()))
        .unwrap_or(parent_w);
    let mut height = px(style.get("height"), parent_h)
        .or_else(|| {
            node.attrs
                .get("height")
                .and_then(|value| value.parse().ok())
        })
        .unwrap_or(0.0);
    if let Some(background) = style
        .get("background-color")
        .or_else(|| style.get("background"))
    {
        let bg = parse_color(background.trim());
        if bg[3] > 0 {
            canvas.fill_rect(node_x, node_y, width, height.max(font_size * 1.4), bg);
        }
    }
    if style.contains_key("border") || style.contains_key("border-color") {
        let border = style
            .get("border-color")
            .map(|value| parse_color(value))
            .unwrap_or(color);
        canvas.stroke_rect(node_x, node_y, width, height.max(font_size * 1.4), border);
    }
    if !node.id.is_empty() {
        boxes.push((
            node.id.clone(),
            node_x,
            node_y,
            width,
            height.max(font_size * 1.4),
        ));
    }
    let mut cursor_y = node_y;
    let text = node.text.trim();
    if !text.is_empty() {
        let align = style
            .get("text-align")
            .map(String::as_str)
            .unwrap_or("left");
        let text_width = text.len() as f32 * font_size * 0.55;
        let text_x = match align {
            "center" => node_x + (width - text_width).max(0.0) / 2.0,
            "right" => node_x + (width - text_width).max(0.0),
            _ => node_x,
        };
        canvas.text(text_x, cursor_y, font_size, color, text);
        cursor_y += font_size * 1.25;
    }
    if node.tag == "canvas"
        && let Some(draw_ops) = ops.get(&node.id)
    {
        for op in draw_ops {
            match op {
                DrawOp::FillRect(ox, oy, w, h, fill) => {
                    canvas.fill_rect(node_x + ox, node_y + oy, *w, *h, *fill)
                }
                DrawOp::StrokeRect(ox, oy, w, h, stroke) => {
                    canvas.stroke_rect(node_x + ox, node_y + oy, *w, *h, *stroke)
                }
                DrawOp::Text(ox, oy, size, fill, text) => {
                    canvas.text(node_x + ox, node_y + oy, *size, *fill, text);
                }
                DrawOp::Line(x0, y0, x1, y1, line_width, stroke) => canvas.line(
                    node_x + x0,
                    node_y + y0,
                    node_x + x1,
                    node_y + y1,
                    *line_width,
                    *stroke,
                ),
                DrawOp::Circle(ox, oy, radius, fill) => {
                    canvas.fill_circle(node_x + ox, node_y + oy, *radius, *fill)
                }
            }
        }
        cursor_y = cursor_y.max(node_y + height);
    }
    for child in &node.children {
        let child_height = layout(
            child,
            css,
            ops,
            node_x,
            if absolute { node_y } else { cursor_y },
            width,
            if height > 0.0 { height } else { parent_h },
            font_size,
            color,
            canvas,
            boxes,
        );
        if !absolute {
            cursor_y += child_height;
        }
    }
    if height == 0.0 {
        height = (cursor_y - node_y).max(if text.is_empty() {
            0.0
        } else {
            font_size * 1.25
        });
    }
    if absolute { 0.0 } else { height }
}

#[derive(Clone, Copy)]
struct Transform {
    a: f32,
    b: f32,
    c: f32,
    d: f32,
    e: f32,
    f: f32,
}

impl Transform {
    fn identity() -> Self {
        Self {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            e: 0.0,
            f: 0.0,
        }
    }
    fn mul(self, other: Self) -> Self {
        Self {
            a: self.a * other.a + self.c * other.b,
            b: self.b * other.a + self.d * other.b,
            c: self.a * other.c + self.c * other.d,
            d: self.b * other.c + self.d * other.d,
            e: self.a * other.e + self.c * other.f + self.e,
            f: self.b * other.e + self.d * other.f + self.f,
        }
    }
    fn point(self, x: f32, y: f32) -> (f32, f32) {
        (
            self.a * x + self.c * y + self.e,
            self.b * x + self.d * y + self.f,
        )
    }
    fn scale_factor(self) -> f32 {
        ((self.a * self.a + self.b * self.b).sqrt()).max(0.01)
    }
}

fn parse_transform(text: &str) -> Transform {
    let mut result = Transform::identity();
    let mut rest = text;
    while let Some(open) = rest.find('(') {
        let name = rest[..open]
            .trim()
            .rsplit(|c: char| c.is_whitespace() || c == ')')
            .next()
            .unwrap_or("");
        let Some(close) = rest[open..].find(')') else {
            break;
        };
        let args: Vec<f32> = rest[open + 1..open + close]
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter_map(|part| part.trim().parse().ok())
            .collect();
        let get = |index: usize, fallback: f32| args.get(index).copied().unwrap_or(fallback);
        let step = match name {
            "translate" => Transform {
                e: get(0, 0.0),
                f: get(1, 0.0),
                ..Transform::identity()
            },
            "scale" => Transform {
                a: get(0, 1.0),
                d: get(1, get(0, 1.0)),
                ..Transform::identity()
            },
            "rotate" => {
                let angle = get(0, 0.0).to_radians();
                let (sin, cos) = angle.sin_cos();
                let rot = Transform {
                    a: cos,
                    b: sin,
                    c: -sin,
                    d: cos,
                    e: 0.0,
                    f: 0.0,
                };
                if args.len() >= 3 {
                    let (cx, cy) = (get(1, 0.0), get(2, 0.0));
                    Transform {
                        e: cx,
                        f: cy,
                        ..Transform::identity()
                    }
                    .mul(rot)
                    .mul(Transform {
                        e: -cx,
                        f: -cy,
                        ..Transform::identity()
                    })
                } else {
                    rot
                }
            }
            "matrix" if args.len() >= 6 => Transform {
                a: get(0, 1.0),
                b: get(1, 0.0),
                c: get(2, 0.0),
                d: get(3, 1.0),
                e: get(4, 0.0),
                f: get(5, 0.0),
            },
            _ => Transform::identity(),
        };
        result = result.mul(step);
        rest = &rest[open + close + 1..];
    }
    result
}

fn attr_f32(node: &serde_json::Value, name: &str) -> f32 {
    node["attrs"][name]
        .as_str()
        .and_then(|value| value.trim().trim_end_matches("px").parse().ok())
        .unwrap_or(0.0)
}

fn node_color(node: &serde_json::Value, name: &str) -> Option<[u8; 4]> {
    let value = node["attrs"][name]
        .as_str()
        .or_else(|| node["style"][name].as_str())?;
    if value == "none" || value == "transparent" {
        return None;
    }
    Some(parse_color(value))
}

fn fill_polygon(canvas: &mut Canvas, points: &[(f32, f32)], color: [u8; 4]) {
    if points.len() < 3 {
        return;
    }
    let min_y = points.iter().map(|p| p.1).fold(f32::MAX, f32::min).floor() as i32;
    let max_y = points.iter().map(|p| p.1).fold(f32::MIN, f32::max).ceil() as i32;
    for y in min_y..=max_y {
        let scan = y as f32 + 0.5;
        let mut crossings: Vec<f32> = Vec::new();
        for index in 0..points.len() {
            let (x0, y0) = points[index];
            let (x1, y1) = points[(index + 1) % points.len()];
            if (y0 <= scan) != (y1 <= scan) {
                crossings.push(x0 + (scan - y0) / (y1 - y0) * (x1 - x0));
            }
        }
        crossings.sort_by(|a, b| a.partial_cmp(b).unwrap());
        for pair in crossings.chunks(2) {
            if pair.len() == 2 {
                canvas.fill_rect(pair[0], y as f32, (pair[1] - pair[0]).max(0.0), 1.0, color);
            }
        }
    }
}

fn stroke_polyline(
    canvas: &mut Canvas,
    points: &[(f32, f32)],
    width: f32,
    color: [u8; 4],
    close: bool,
) {
    for pair in points.windows(2) {
        canvas.line(pair[0].0, pair[0].1, pair[1].0, pair[1].1, width, color);
    }
    if close && points.len() > 2 {
        let first = points[0];
        let last = points[points.len() - 1];
        canvas.line(last.0, last.1, first.0, first.1, width, color);
    }
}

/// SVG path subset: M L H V C Q A Z, absolute and relative,
/// flattened to polylines per subpath.
fn parse_path(data: &str) -> Vec<Vec<(f32, f32)>> {
    let mut tokens: Vec<PathToken> = Vec::new();
    let chars: Vec<char> = data.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if ch.is_ascii_alphabetic() {
            tokens.push(PathToken::Cmd(ch));
            index += 1;
        } else if ch.is_ascii_digit() || ch == '-' || ch == '+' || ch == '.' {
            let start = index;
            if ch == '-' || ch == '+' {
                index += 1;
            }
            let mut seen_dot = false;
            while index < chars.len() {
                let c = chars[index];
                if c.is_ascii_digit() {
                    index += 1;
                } else if c == '.' && !seen_dot {
                    seen_dot = true;
                    index += 1;
                } else if (c == 'e' || c == 'E')
                    && index + 1 < chars.len()
                    && (chars[index + 1].is_ascii_digit() || chars[index + 1] == '-')
                {
                    index += 2;
                } else {
                    break;
                }
            }
            let text: String = chars[start..index].iter().collect();
            if let Ok(value) = text.parse() {
                tokens.push(PathToken::Num(value));
            }
        } else {
            index += 1;
        }
    }
    let mut subpaths: Vec<Vec<(f32, f32)>> = Vec::new();
    let mut current: Vec<(f32, f32)> = Vec::new();
    let mut pos = (0.0f32, 0.0f32);
    let mut start = pos;
    let mut cmd = 'M';
    let mut i = 0;
    let num = |tokens: &[PathToken], i: &mut usize| -> f32 {
        match tokens.get(*i) {
            Some(PathToken::Num(value)) => {
                *i += 1;
                *value
            }
            _ => 0.0,
        }
    };
    while i < tokens.len() {
        if let PathToken::Cmd(next) = tokens[i] {
            cmd = next;
            i += 1;
            if cmd == 'Z' || cmd == 'z' {
                if !current.is_empty() {
                    current.push(start);
                    subpaths.push(std::mem::take(&mut current));
                }
                pos = start;
                continue;
            }
            if i >= tokens.len() {
                break;
            }
        }
        let relative = cmd.is_ascii_lowercase();
        let base = if relative { pos } else { (0.0, 0.0) };
        match cmd.to_ascii_uppercase() {
            'M' => {
                if !current.is_empty() {
                    subpaths.push(std::mem::take(&mut current));
                }
                pos = (base.0 + num(&tokens, &mut i), base.1 + num(&tokens, &mut i));
                start = pos;
                current.push(pos);
                cmd = if relative { 'l' } else { 'L' };
            }
            'L' => {
                pos = (base.0 + num(&tokens, &mut i), base.1 + num(&tokens, &mut i));
                current.push(pos);
            }
            'H' => {
                pos.0 = base.0 + num(&tokens, &mut i);
                current.push(pos);
            }
            'V' => {
                pos.1 = base.1 + num(&tokens, &mut i);
                current.push(pos);
            }
            'C' => {
                let p1 = (base.0 + num(&tokens, &mut i), base.1 + num(&tokens, &mut i));
                let p2 = (base.0 + num(&tokens, &mut i), base.1 + num(&tokens, &mut i));
                let end = (base.0 + num(&tokens, &mut i), base.1 + num(&tokens, &mut i));
                for step in 1..=16 {
                    let t = step as f32 / 16.0;
                    let u = 1.0 - t;
                    current.push((
                        u * u * u * pos.0
                            + 3.0 * u * u * t * p1.0
                            + 3.0 * u * t * t * p2.0
                            + t * t * t * end.0,
                        u * u * u * pos.1
                            + 3.0 * u * u * t * p1.1
                            + 3.0 * u * t * t * p2.1
                            + t * t * t * end.1,
                    ));
                }
                pos = end;
            }
            'Q' | 'S' | 'T' => {
                let p1 = (base.0 + num(&tokens, &mut i), base.1 + num(&tokens, &mut i));
                let end = (base.0 + num(&tokens, &mut i), base.1 + num(&tokens, &mut i));
                for step in 1..=12 {
                    let t = step as f32 / 12.0;
                    let u = 1.0 - t;
                    current.push((
                        u * u * pos.0 + 2.0 * u * t * p1.0 + t * t * end.0,
                        u * u * pos.1 + 2.0 * u * t * p1.1 + t * t * end.1,
                    ));
                }
                pos = end;
            }
            'A' => {
                let _rx = num(&tokens, &mut i);
                let _ry = num(&tokens, &mut i);
                let _rot = num(&tokens, &mut i);
                let _large = num(&tokens, &mut i);
                let _sweep = num(&tokens, &mut i);
                pos = (base.0 + num(&tokens, &mut i), base.1 + num(&tokens, &mut i));
                current.push(pos);
            }
            _ => break,
        }
    }
    if !current.is_empty() {
        subpaths.push(current);
    }
    subpaths
}

enum PathToken {
    Cmd(char),
    Num(f32),
}

#[allow(clippy::too_many_arguments)]
fn css_for(
    node: &serde_json::Value,
    css: &[(String, HashMap<String, String>)],
    ancestors: &[String],
) -> HashMap<String, String> {
    let tag = node["tag"].as_str().unwrap_or("");
    let classes: Vec<&str> = node["cls"]
        .as_str()
        .unwrap_or("")
        .split_whitespace()
        .collect();
    let mut style = HashMap::new();
    for (selector, decls) in css {
        for part in selector.split(',') {
            let words: Vec<&str> = part.split_whitespace().collect();
            let Some(last) = words.last() else { continue };
            let matches = if let Some(class) = last.strip_prefix('.') {
                classes.contains(&class)
            } else if let Some((want_tag, class)) = last.split_once('.') {
                tag == want_tag && classes.contains(&class)
            } else {
                tag == *last
            };
            if !matches {
                continue;
            }
            // Descendant selectors like ".day text": every
            // earlier word must match an ancestor class or tag.
            let ancestors_match = words[..words.len() - 1].iter().all(|word| {
                let want = word.strip_prefix('.').unwrap_or(word);
                ancestors.iter().any(|known| known == want)
            });
            if ancestors_match {
                style.extend(decls.clone());
            }
        }
    }
    style
}

#[allow(clippy::too_many_arguments)]
fn draw_node(
    node: &serde_json::Value,
    canvas: &mut Canvas,
    transform: Transform,
    panel_w: f32,
    panel_h: f32,
    inherited_fill: [u8; 4],
    font_size: f32,
    css: &[(String, HashMap<String, String>)],
    ancestors: &[String],
) {
    let tag = node["tag"].as_str().unwrap_or("");
    if node["style"]["display"].as_str() == Some("none")
        || node["attrs"]["display"].as_str() == Some("none")
        || node["style"]["visibility"].as_str() == Some("hidden")
    {
        return;
    }
    let mut transform = transform;
    if let Some(text) = node["attrs"]["transform"].as_str() {
        transform = transform.mul(parse_transform(text));
    }
    if let Some(text) = node["style"]["transform"].as_str() {
        transform = transform.mul(parse_transform(text));
    }
    let css_style = css_for(node, css, ancestors);
    if css_style
        .get("opacity")
        .is_some_and(|value| value.trim() == "0")
    {
        return;
    }
    let fill = node_color(node, "fill")
        .or_else(|| css_style.get("fill").map(|value| parse_color(value)))
        .unwrap_or(inherited_fill);
    let font_size = node["attrs"]["font-size"]
        .as_str()
        .and_then(|value| value.trim().trim_end_matches("px").parse().ok())
        .or_else(|| {
            css_style
                .get("font-size")
                .and_then(|value| value.trim().trim_end_matches("px").parse().ok())
        })
        .unwrap_or(font_size);
    let stroke_width = {
        let raw = attr_f32(node, "stroke-width");
        if raw > 0.0 {
            raw * transform.scale_factor()
        } else {
            1.0
        }
    };
    let map = |points: &[(f32, f32)]| -> Vec<(f32, f32)> {
        points.iter().map(|p| transform.point(p.0, p.1)).collect()
    };
    match tag {
        "svg" => {
            if let Some(background) = css_style
                .get("background")
                .or_else(|| css_style.get("background-color"))
            {
                let color = parse_color(background.trim());
                canvas.fill_rect(0.0, 0.0, panel_w, panel_h, color);
            }
            if let Some(view_box) = node["attrs"]["viewBox"].as_str() {
                let parts: Vec<f32> = view_box
                    .split(|c: char| c == ',' || c.is_whitespace())
                    .filter_map(|part| part.trim().parse().ok())
                    .collect();
                if parts.len() == 4 && parts[2] > 0.0 && parts[3] > 0.0 {
                    let scale = (panel_w / parts[2]).min(panel_h / parts[3]);
                    transform = Transform {
                        a: scale,
                        d: scale,
                        e: -parts[0] * scale,
                        f: -parts[1] * scale,
                        ..Transform::identity()
                    }
                    .mul(transform);
                }
            }
        }
        "path" => {
            if let Some(data) = node["attrs"]["d"].as_str() {
                for subpath in parse_path(data) {
                    let points = map(&subpath);
                    if node_color(node, "fill").is_some() {
                        fill_polygon(canvas, &points, fill);
                    }
                    if let Some(stroke) = node_color(node, "stroke") {
                        stroke_polyline(canvas, &points, stroke_width, stroke, false);
                    }
                }
            }
        }
        "circle" | "ellipse" => {
            let (cx, cy) = transform.point(attr_f32(node, "cx"), attr_f32(node, "cy"));
            let radius = attr_f32(node, "r").max(attr_f32(node, "rx")) * transform.scale_factor();
            if node_color(node, "fill").is_some() || node["attrs"]["fill"].is_null() {
                canvas.fill_circle(cx, cy, radius, fill);
            }
            if let Some(stroke) = node_color(node, "stroke") {
                for step in 0..64 {
                    let a0 = step as f32 / 64.0 * std::f32::consts::TAU;
                    let a1 = (step + 1) as f32 / 64.0 * std::f32::consts::TAU;
                    canvas.line(
                        cx + radius * a0.cos(),
                        cy + radius * a0.sin(),
                        cx + radius * a1.cos(),
                        cy + radius * a1.sin(),
                        stroke_width,
                        stroke,
                    );
                }
            }
        }
        "rect" => {
            let (x, y) = transform.point(attr_f32(node, "x"), attr_f32(node, "y"));
            let w = attr_f32(node, "width") * transform.scale_factor();
            let h = attr_f32(node, "height") * transform.scale_factor();
            if node_color(node, "fill").is_some() {
                canvas.fill_rect(x, y, w, h, fill);
            }
            if let Some(stroke) = node_color(node, "stroke") {
                canvas.stroke_rect(x, y, w, h, stroke);
            }
        }
        "line" => {
            let (x0, y0) = transform.point(attr_f32(node, "x1"), attr_f32(node, "y1"));
            let (x1, y1) = transform.point(attr_f32(node, "x2"), attr_f32(node, "y2"));
            let stroke = node_color(node, "stroke").unwrap_or(fill);
            canvas.line(x0, y0, x1, y1, stroke_width, stroke);
        }
        "polyline" | "polygon" => {
            if let Some(raw) = node["attrs"]["points"].as_str() {
                let nums: Vec<f32> = raw
                    .split(|c: char| c == ',' || c.is_whitespace())
                    .filter_map(|part| part.trim().parse().ok())
                    .collect();
                let points: Vec<(f32, f32)> = nums
                    .chunks(2)
                    .filter(|pair| pair.len() == 2)
                    .map(|pair| transform.point(pair[0], pair[1]))
                    .collect();
                if tag == "polygon" && node_color(node, "fill").is_some() {
                    fill_polygon(canvas, &points, fill);
                }
                if let Some(stroke) = node_color(node, "stroke") {
                    stroke_polyline(canvas, &points, stroke_width, stroke, tag == "polygon");
                }
            }
        }
        "text" | "tspan" => {
            let mut owned = node["text"].as_str().unwrap_or("").to_owned();
            if let Some(children) = node["children"].as_array() {
                for child in children {
                    owned.push_str(child["text"].as_str().unwrap_or(""));
                }
            }
            let text = owned.trim();
            if !text.is_empty() {
                let (x, y) = transform.point(attr_f32(node, "x"), attr_f32(node, "y"));
                let size = font_size * transform.scale_factor();
                let anchor = node["attrs"]["text-anchor"].as_str().unwrap_or("start");
                let width = text.len() as f32 * size * 0.55;
                let x = match anchor {
                    "middle" => x - width / 2.0,
                    "end" => x - width,
                    _ => x,
                };
                canvas.text(x, y - size, size, fill, text);
            }
        }
        _ => {
            let text = node["text"].as_str().unwrap_or("").trim();
            if !text.is_empty() && tag != "#text" {
                let color = node_color(node, "color").unwrap_or(fill);
                let (x, y) = transform.point(0.0, 0.0);
                canvas.text(x + 8.0, y + 8.0, font_size, color, text);
            }
        }
    }
    if let Some(children) = node["children"].as_array() {
        let mut child_ancestors: Vec<String> = ancestors.to_vec();
        child_ancestors.push(tag.to_owned());
        for class in node["cls"].as_str().unwrap_or("").split_whitespace() {
            child_ancestors.push(class.to_owned());
        }
        for child in children {
            if child["tag"].as_str() == Some("#text") && (tag == "text" || tag == "tspan") {
                continue;
            }
            draw_node(
                child,
                canvas,
                transform,
                panel_w,
                panel_h,
                fill,
                font_size,
                css,
                &child_ancestors,
            );
        }
    }
}

const SHIM: &str = r#"
var __timers = [];
var __now = 0;
var __instruments = [];
var __clickHandlers = {};
function setTimeout(fn, ms) { __timers.push({fn: fn, at: __now + (ms||0), every: 0}); return __timers.length; }
function setInterval(fn, ms) { __timers.push({fn: fn, at: __now + (ms||0), every: ms||16}); return __timers.length; }
function clearTimeout(id) {}
function clearInterval(id) {}
var console = {
  log: function() { __host('log', Array.prototype.join.call(arguments, ' '), '', ''); },
  warn: function() { __host('log', 'warn: ' + Array.prototype.join.call(arguments, ' '), '', ''); },
  error: function() { __host('log', 'error: ' + Array.prototype.join.call(arguments, ' '), '', ''); }
};
var __elementCache = {};
var __elementSeq = 0;
class Node {}
class HTMLElement extends Node {}
class SVGElement extends HTMLElement {}
class Text extends Node {}
function __makeElement(id, tag) {
  var el = new HTMLElement();
  el.id = id || '';
  el.nodeType = 1;
  el.tagName = String(tag || 'div').toUpperCase();
  el.localName = String(tag || 'div').toLowerCase();
  el.children = [];
  el.childNodes = el.children;
  el.parentNode = null;
  el.dataset = {};
  el.__attrs = {};
  el.__classes = {};
  el.__style = {};
  el.__text = '';
  el.__listeners = {};
  Object.defineProperty(el, 'textContent', {
    get: function() {
      var own = el.__text || (el.id ? __host('getText', el.id, '', '') : '');
      return own + el.children.map(function(c) { return c.textContent || ''; }).join('');
    },
    set: function(v) {
      el.__text = String(v);
      el.children.length = 0;
      if (el.id) __host('setText', el.id, String(v), '');
    }
  });
  Object.defineProperty(el, 'innerText', {
    get: function() { return el.textContent; },
    set: function(v) { el.textContent = v; }
  });
  Object.defineProperty(el, 'innerHTML', {
    get: function() { return el.__text; },
    set: function(v) {
      el.__text = '';
      el.children.length = 0;
      if (el.id) __host('setHtml', el.id, String(v), '');
      if (v) el.__text = String(v).replace(/<[^>]*>/g, ' ');
    }
  });
  Object.defineProperty(el, 'className', {
    get: function() { return Object.keys(el.__classes).join(' '); },
    set: function(v) {
      el.__classes = {};
      String(v).split(/\s+/).forEach(function(c) { if (c) el.__classes[c] = true; });
    }
  });
  Object.defineProperty(el, 'nodeValue', {
    get: function() { return el.__text; },
    set: function(v) { el.__text = String(v); }
  });
  Object.defineProperty(el, 'data', {
    get: function() { return el.__text; },
    set: function(v) { el.__text = String(v); }
  });
  Object.defineProperty(el, 'lastChild', {
    get: function() { return el.children.length ? el.children[el.children.length - 1] : null; }
  });
  Object.defineProperty(el, 'firstChild', {
    get: function() { return el.children.length ? el.children[0] : null; }
  });
  Object.defineProperty(el, 'nextSibling', {
    get: function() {
      if (!el.parentNode) return null;
      var at = el.parentNode.children.indexOf(el);
      return el.parentNode.children[at + 1] || null;
    }
  });
  Object.defineProperty(el, 'previousSibling', {
    get: function() {
      if (!el.parentNode) return null;
      var at = el.parentNode.children.indexOf(el);
      return at > 0 ? el.parentNode.children[at - 1] : null;
    }
  });
  el.classList = {
    add: function() { for (var i = 0; i < arguments.length; i++) el.__classes[arguments[i]] = true; },
    remove: function() { for (var i = 0; i < arguments.length; i++) delete el.__classes[arguments[i]]; },
    toggle: function(c, force) {
      var on = force !== undefined ? !!force : !el.__classes[c];
      if (on) el.__classes[c] = true; else delete el.__classes[c];
      return on;
    },
    contains: function(c) { return !!el.__classes[c]; }
  };
  el.setAttribute = function(name, value) {
    el.__attrs[name] = String(value);
    if (name === 'id') { el.id = String(value); __elementCache[el.id] = el; }
    if (name === 'class') el.className = value;
    if (el.id) __host('setAttr', el.id, name, String(value));
  };
  el.setAttributeNS = function(ns, name, value) { el.setAttribute(name, value); };
  el.getAttribute = function(name) { return name in el.__attrs ? el.__attrs[name] : null; };
  el.removeAttribute = function(name) { delete el.__attrs[name]; };
  el.hasAttribute = function(name) { return name in el.__attrs; };
  el.addEventListener = function(name, fn) {
    (el.__listeners[name] = el.__listeners[name] || []).push(fn);
    if (name === 'click' && el.id) (__clickHandlers[el.id] = __clickHandlers[el.id] || []).push(fn);
  };
  el.removeEventListener = function() {};
  el.appendChild = function(child) {
    if (!child || typeof child !== 'object') return child;
    if (child.parentNode) child.parentNode.removeChild(child);
    child.parentNode = el;
    el.children.push(child);
    return child;
  };
  el.insertBefore = function(child, ref) {
    if (!child || typeof child !== 'object') return child;
    if (child.parentNode) child.parentNode.removeChild(child);
    child.parentNode = el;
    var at = ref ? el.children.indexOf(ref) : -1;
    if (at < 0) el.children.push(child); else el.children.splice(at, 0, child);
    return child;
  };
  el.removeChild = function(child) {
    var at = el.children.indexOf(child);
    if (at >= 0) el.children.splice(at, 1);
    if (child) child.parentNode = null;
    return child;
  };
  el.replaceChild = function(child, old) { el.insertBefore(child, old); el.removeChild(old); return old; };
  el.remove = function() { if (el.parentNode) el.parentNode.removeChild(el); };
  el.querySelector = function(sel) { return __queryWithin(el, sel) || __makeElement('', __selectorTag(sel)); };
  el.querySelectorAll = function(sel) { var f = __queryWithin(el, sel); return f ? [f] : []; };
  el.getElementsByTagName = function(tag) {
    return el.children.filter(function(c) { return c.localName === String(tag).toLowerCase(); });
  };
  el.getContext = function() { return __canvasContext(el.id); };
  el.getBoundingClientRect = function() {
    return { x: 0, y: 0, left: 0, top: 0, right: window.innerWidth, bottom: window.innerHeight,
             width: window.innerWidth, height: window.innerHeight };
  };
  el.insertAdjacentHTML = function(position, html) {
    var text = String(html).replace(/<[^>]*>/g, ' ');
    var node = document.createTextNode(text);
    if (position === 'afterbegin') el.insertBefore(node, el.children[0] || null);
    else if (position === 'beforebegin' && el.parentNode) el.parentNode.insertBefore(node, el);
    else if (position === 'afterend' && el.parentNode) el.parentNode.appendChild(node);
    else el.appendChild(node);
  };
  el.insertAdjacentElement = function(position, child) {
    if (position === 'beforeend') el.appendChild(child);
    else if (position === 'afterbegin') el.insertBefore(child, el.children[0] || null);
    else if (el.parentNode) el.parentNode.insertBefore(child, position === 'afterend' ? null : el);
    return child;
  };
  el.before = function(child) { if (el.parentNode) el.parentNode.insertBefore(child, el); };
  el.after = function(child) { if (el.parentNode) el.parentNode.appendChild(child); };
  el.replaceWith = function(child) { el.before(child); el.remove(); };
  el.cloneNode = function(deep) {
    var copy = __makeElement('', el.localName);
    copy.__attrs = Object.assign({}, el.__attrs);
    copy.__classes = Object.assign({}, el.__classes);
    copy.__text = el.__text;
    if (deep) el.children.forEach(function(c) { copy.appendChild(c.cloneNode(true)); });
    return copy;
  };
  el.contains = function(other) {
    if (other === el) return true;
    return el.children.some(function(c) { return c.contains && c.contains(other); });
  };
  el.closest = function(sel) {
    var node = el;
    while (node) { if (__matches(node, sel)) return node; node = node.parentNode; }
    return null;
  };
  el.matches = function(sel) { return __matches(el, sel); };
  el.focus = function() {}; el.blur = function() {}; el.click = function() {};
  el.style = new Proxy(el.__style, {
    set: function(target, prop, value) {
      target[prop] = value;
      if (el.id) {
        var cssName = String(prop).replace(/([A-Z])/g, '-$1').toLowerCase();
        __host('setStyle', el.id, cssName, String(value));
      }
      return true;
    },
    get: function(target, prop) {
      if (prop === 'setProperty') return function(name, value) {
        target[name] = value;
        if (el.id) __host('setStyle', el.id, String(name), String(value));
      };
      if (prop === 'getPropertyValue') return function(name) { return target[name] || ''; };
      if (prop === 'removeProperty') return function(name) { delete target[name]; return ''; };
      if (prop in target) return target[prop];
      if (el.id) {
        var cssName = String(prop).replace(/([A-Z])/g, '-$1').toLowerCase();
        return __host('getStyle', el.id, cssName, '');
      }
      return '';
    }
  });
  return el;
}
function __selectorTag(sel) {
  var m = /([a-zA-Z][a-zA-Z0-9-]*)\s*$/.exec(String(sel).trim());
  return m ? m[1] : 'div';
}
function __matches(el, sel) {
  sel = String(sel).trim().replace(/^:scope\s*>\s*/, '');
  if (sel.charAt(0) === '#') return el.id === sel.slice(1);
  if (sel.charAt(0) === '.') return !!el.__classes[sel.slice(1)];
  var parts = sel.split('.');
  if (el.localName !== parts[0].toLowerCase()) return false;
  return parts.slice(1).every(function(c) { return el.__classes[c]; });
}
function __queryWithin(el, sel) {
  for (var i = 0; i < el.children.length; i++) {
    if (__matches(el.children[i], sel)) return el.children[i];
    var found = __queryWithin(el.children[i], sel);
    if (found) return found;
  }
  return null;
}
function __element(id, tag) {
  if (!id) return null;
  if (__elementCache[id]) return __elementCache[id];
  var el = __makeElement(id, tag || 'div');
  __elementCache[id] = el;
  return el;
}
function __serializeElement(el, depth) {
  if (!el || depth > 24) return null;
  var style = {};
  Object.keys(el.__style).forEach(function(k) { style[k] = String(el.__style[k]); });
  return {
    tag: el.localName, id: el.id, cls: el.className,
    attrs: el.__attrs, style: style, text: el.__text || '',
    children: el.children.map(function(c) { return __serializeElement(c, depth + 1); })
      .filter(function(c) { return c; })
  };
}
function __openespSerialize() {
  var roots = [];
  Object.keys(__elementCache).forEach(function(id) {
    var el = __elementCache[id];
    if (el.children.length && !el.parentNode) roots.push(__serializeElement(el, 0));
  });
  return JSON.stringify(roots);
}
function __canvasContext(id) {
  var ctx = { fillStyle: '#fff', strokeStyle: '#fff', font: '16px sans-serif', lineWidth: 1, textAlign: 'left' };
  function fontSize() { var m = /([0-9.]+)px/.exec(ctx.font); return m ? m[1] : '16'; }
  ctx.fillRect = function(x, y, w, h) { __host('canvas', id, 'fillRect', [x,y,w,h,ctx.fillStyle].join('|')); };
  ctx.strokeRect = function(x, y, w, h) { __host('canvas', id, 'strokeRect', [x,y,w,h,ctx.strokeStyle].join('|')); };
  ctx.clearRect = function(x, y, w, h) { __host('canvas', id, 'clear', ''); };
  ctx.fillText = function(text, x, y) { __host('canvas', id, 'fillText', [text,x,y,fontSize(),ctx.fillStyle].join('|')); };
  ctx.strokeText = ctx.fillText;
  ctx.beginPath = function() { ctx.__path = []; };
  ctx.moveTo = function(x, y) { ctx.__path = [[x,y]]; };
  ctx.lineTo = function(x, y) { (ctx.__path = ctx.__path || []).push([x,y]); };
  ctx.arc = function(x, y, r) { __host('canvas', id, 'arc', [x,y,r,ctx.fillStyle].join('|')); };
  ctx.fill = function() {};
  ctx.stroke = function() {
    var path = ctx.__path || [];
    for (var i = 1; i < path.length; i++) {
      __host('canvas', id, 'line', [path[i-1][0],path[i-1][1],path[i][0],path[i][1],ctx.lineWidth,ctx.strokeStyle].join('|'));
    }
  };
  ctx.save = function() {}; ctx.restore = function() {};
  ctx.translate = function() {}; ctx.rotate = function() {}; ctx.scale = function() {};
  ctx.measureText = function(text) { return { width: String(text).length * 9 }; };
  return ctx;
}
var document = {
  getElementById: function(id) { return __element(id); },
  querySelector: function(sel) { return __element(__host('query', sel, '', '')); },
  querySelectorAll: function(sel) { var found = __element(__host('query', sel, '', '')); return found ? [found] : []; },
  createElement: function(tag) { return __makeElement('', tag); },
  createElementNS: function(ns, tag) { return __makeElement('', tag); },
  createTextNode: function(text) { var n = __makeElement('', '#text'); Object.setPrototypeOf(n, Text.prototype); n.nodeType = 3; n.__text = String(text); return n; },
  addEventListener: function() {},
  body: null
};
document.body = __element('root');
var window = globalThis;
window.addEventListener = function() {};
window.innerWidth = 1024;
window.innerHeight = 1024;
var SimVar = {
  GetSimVarValue: function(name, unit) {
    var raw = __host('getVar', String(name), String(unit || 'number'), '');
    if (unit === 'xyz') {
      var parts = String(raw).split(',').map(parseFloat);
      return { x: parts[0] || 0, y: parts[1] || 0, z: parts[2] || 0 };
    }
    if (unit === 'latlonalt') {
      var ll = String(raw).split(',').map(parseFloat);
      return { lat: ll[0] || 0, long: ll[1] || 0, alt: ll[2] || 0 };
    }
    var number = parseFloat(raw);
    return isNaN(number) ? raw : number;
  },
  SetSimVarValue: function(name, unit, value) {
    __host('setVar', String(name), String(unit || 'number'), String(value));
    return Promise.resolve();
  },
  GetGameVarValue: function(name, unit) { return SimVar.GetSimVarValue(name, unit); },
  SetGameVarValue: function(name, unit, value) { return SimVar.SetSimVarValue(name, unit, value); },
  GetGlobalVarValue: function(name, unit) { return SimVar.GetSimVarValue(name, unit); },
  GetSimVarArrayValues: function() { return []; }
};
function GetSimVarValue(name, unit) { return SimVar.GetSimVarValue(name, unit); }
var __registeredVars = [];
SimVar.GetRegisteredId = function(name, unit) {
  for (var i = 0; i < __registeredVars.length; i++) {
    if (__registeredVars[i].name === name) return i + 1;
  }
  __registeredVars.push({ name: String(name), unit: String(unit || 'number') });
  return __registeredVars.length;
};
SimVar.GetSimVarValueFastReg = function(id) {
  var entry = __registeredVars[id - 1];
  if (!entry) return 0;
  var raw = __host('getVar', entry.name, entry.unit, '');
  var number = parseFloat(raw);
  return isNaN(number) ? raw : number;
};
var simvar = {
  getValueReg: function(id) { return SimVar.GetSimVarValueFastReg(id); },
  setValueReg: function(id, value) { SimVar.SetSimVarValueFastReg(id, value); }
};
SimVar.SetSimVarValueFastReg = function(id, value) {
  var entry = __registeredVars[id - 1];
  if (entry) __host('setVar', entry.name, entry.unit, String(value));
};

var Coherent = {
  call: function(name, topic, payload) {
    if (name === 'COMM_BUS_WASM_CALLBACK') {
      __host('commbus', String(topic), String(payload == null ? '' : payload), '');
    } else {
      __host('event', 'COHERENT_' + name, '0', '');
    }
    return Promise.resolve(null);
  },
  on: function() {},
  trigger: function(name) { __host('event', 'COHERENT_' + name, '0', ''); }
};
function Include(path) {
  var code = __host('include', String(path), '', '');
  if (code) (0, eval)(code);
  else __host('log', 'base script missing (shimmed): ' + path, '', '');
}
Include.addScript = function(path) { Include(path); };
Include.addCSS = function() {};
Include.addImport = function(path) { Include(path); };
// Base-sim globals from fs-base-ui /JS and avionics scripts,
// reimplemented from documented SDK behaviour. Instruments
// import those files by absolute VFS path; the package does not
// ship them, so the host provides the surface instead.
var __storedData = {};
function GetStoredData(key) {
  return key in __storedData ? __storedData[key] : null;
}
function SetStoredData(key, data) { __storedData[key] = String(data); }
function DeleteStoredData(key) { delete __storedData[key]; }
var localStorage = {
  getItem: function(k) { return GetStoredData(k); },
  setItem: function(k, v) { SetStoredData(k, v); },
  removeItem: function(k) { DeleteStoredData(k); },
  clear: function() { __storedData = {}; }
};
var sessionStorage = localStorage;
var RunwayDesignator = {
  RUNWAY_DESIGNATOR_NONE: 0, RUNWAY_DESIGNATOR_LEFT: 1,
  RUNWAY_DESIGNATOR_RIGHT: 2, RUNWAY_DESIGNATOR_CENTER: 3,
  RUNWAY_DESIGNATOR_WATER: 4, RUNWAY_DESIGNATOR_A: 5,
  RUNWAY_DESIGNATOR_B: 6
};
Object.keys(RunwayDesignator).forEach(function(k) {
  RunwayDesignator[RunwayDesignator[k]] = k;
});
var GameState = { briefing: 2, ingame: 3 };
class Vec2 {
  constructor(x, y) { this.x = x || 0; this.y = y || 0; }
}
class Vec3 {
  constructor(x, y, z) { this.x = x || 0; this.y = y || 0; this.z = z || 0; }
}
class LatLong {
  constructor(lat, lon) { this.lat = lat || 0; this.long = lon || 0; this.lon = this.long; }
}
var Avionics = {
  Utils: {
    DEG: 180 / Math.PI,
    RAD: Math.PI / 180,
    clamp: function(v, min, max) { return Math.min(max, Math.max(min, v)); },
    lerp: function(a, b, t) { return a + (b - a) * t; }
  },
  Curve: class { constructor() { this.points = []; } },
  CurveTool: {
    StringColorRGBInterpolation: function() { return '#ffffff'; }
  }
};
function requestAnimationFrame(fn) { return setTimeout(function() { fn(__now); }, 16); }
function cancelAnimationFrame(id) { clearTimeout(id); }
var performance = { now: function() { return __now; } };
var location = { href: 'coui://html_ui/', pathname: '/', search: '', hash: '' };
var navigator = { userAgent: 'openESP', language: 'en-US' };
class XMLHttpRequest {
  open() {} setRequestHeader() {}
  send() { if (this.onerror) this.onerror(new Error('network disabled in instrument host')); }
}
class Image { constructor() { this.width = 0; this.height = 0; } }
class ResizeObserver { observe() {} unobserve() {} disconnect() {} }
class MutationObserver { observe() {} disconnect() {} }
class IntersectionObserver { observe() {} disconnect() {} }
function registerViewListener() { return { on: function() {}, trigger: function() {} }; }
function RegisterViewListener() { return registerViewListener(); }
function RegisterGenericDataListener() { return { on: function() {}, trigger: function() {} }; }
class BaseInstrument extends Object {
  constructor() { super(); this.isInteractive = true; }
  connectedCallback() {}
  disconnectedCallback() {}
  Init() {}
  Update() {}
  onInteractionEvent() {}
  parseXMLConfig() {}
  getGameState() { return 3; }
  get templateID() { return ''; }
  get isElectricityAvailable() { return true; }
}
BaseInstrument.allInstrumentsLoaded = true;
function registerInstrument(name, ctor) {
  try {
    var instance = new ctor();
    __instruments.push(instance);
    if (instance.connectedCallback) instance.connectedCallback();
    if (instance.Init) instance.Init();
  } catch (e) {
    console.error('registerInstrument ' + name + ': ' + e.message);
  }
}
var customElements = { define: function(name, ctor) { registerInstrument(name, ctor); } };
function __openespStart() {
  if (typeof onInstrumentLoaded === 'function') onInstrumentLoaded();
}
function __openespUpdate(dtMs) {
  __now += dtMs;
  var due = __timers.filter(function(timer) { return timer.at <= __now; });
  __timers = __timers.filter(function(timer) { return timer.at > __now; });
  due.forEach(function(timer) {
    try { timer.fn(); } catch (e) { console.error('timer: ' + e.message); }
    if (timer.every > 0) { timer.at = __now + timer.every; __timers.push(timer); }
  });
  __instruments.forEach(function(instance) {
    try { if (instance.Update) instance.Update(); } catch (e) { console.error('Update: ' + e.message); }
  });
  if (typeof update === 'function') update();
}
function __openespClick(id) {
  (__clickHandlers[id] || []).forEach(function(fn) {
    try { fn({ target: __element(id) }); } catch (e) { console.error('click: ' + e.message); }
  });
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_html_instrument_lights_up_and_clicks() {
        let dir = tempfile::tempdir().unwrap();
        let package = dir.path();
        std::fs::create_dir_all(package.join("html_ui/Pages/VCockpit/Instruments/Test")).unwrap();
        let html_path = package.join("html_ui/Pages/VCockpit/Instruments/Test/test.html");
        std::fs::write(
            package.join("html_ui/Pages/VCockpit/Instruments/Test/test.css"),
            "#root { background-color: #001133; width: 256px; height: 256px; }
             #speed { color: #00ff88; font-size: 42px; text-align: center; }
             #btn { background-color: #224466; color: white; font-size: 20px; height: 40px; }",
        )
        .unwrap();
        std::fs::write(
            package.join("html_ui/Pages/VCockpit/Instruments/Test/test.js"),
            "class TestGauge extends BaseInstrument {
               connectedCallback() {
                 document.getElementById('btn').addEventListener('click', () => {
                   SimVar.SetSimVarValue('L:CLICKS', 'number',
                     SimVar.GetSimVarValue('L:CLICKS', 'number') + 1);
                 });
               }
               Update() {
                 const speed = SimVar.GetSimVarValue('AIRSPEED INDICATED', 'knots');
                 document.getElementById('speed').textContent = Math.round(speed) + ' KT';
                 const ctx = document.getElementById('tape').getContext('2d');
                 ctx.clearRect(0,0,256,60);
                 ctx.fillStyle = '#ffcc00';
                 ctx.fillRect(10, 10, speed / 2, 20);
               }
             }
             registerInstrument('test-gauge', TestGauge);",
        )
        .unwrap();
        let html = r#"<script type="text/html" id="Test_Template">
            <div id="root">
              <div id="speed">--- KT</div>
              <canvas id="tape" width="256" height="60"></canvas>
              <div id="btn">PUSH</div>
            </div>
          </script>
          <link rel="stylesheet" href="/Pages/VCockpit/Instruments/Test/test.css" />
          <script type="text/html" import-script="/Pages/VCockpit/Instruments/Test/test.js"></script>"#;
        let mut instrument =
            HtmlInstrument::from_html(package, &html_path, html, 256, 256).unwrap();
        instrument
            .bank
            .borrow_mut()
            .set_number('A', "AIRSPEED INDICATED", 250.0);
        instrument.update(0.016).unwrap();
        assert!(
            instrument.canvas.lit_pixels() > 5_000,
            "{}",
            instrument.log().join("\n")
        );
        assert!(instrument.mouse(20.0, 120.0).unwrap());
        assert_eq!(instrument.bank.borrow_mut().number('L', "CLICKS"), 1.0);
    }

    #[test]
    fn base_shims_and_svg_tree_light_up() {
        let dir = tempfile::tempdir().unwrap();
        let package = dir.path();
        let html_path = package.join("test.html");
        let html = r##"<script type="text/html" id="T"><div id="Content"><h1>loading</h1></div></script>
          <script type="text/html" import-script="/JS/dataStorage.js"></script>
          <script>
            Include.addScript("/JS/dataStorage.js");
            SetStoredData("k", "v");
            if (GetStoredData("k") !== "v") throw new Error("storage");
            if (RunwayDesignator.RUNWAY_DESIGNATOR_LEFT !== 1) throw new Error("designator");
            var cam = SimVar.GetGameVarValue("CAMERA POS IN PLANE", "xyz");
            var pos = new Vec3(cam.x, cam.y, cam.z);
            class Clock extends BaseInstrument {
              connectedCallback() {
                var root = document.getElementById("Content");
                root.querySelector(":scope > h1").remove();
                var svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
                svg.setAttribute("viewBox", "0 0 100 100");
                var face = document.createElementNS("http://www.w3.org/2000/svg", "circle");
                face.setAttribute("cx", "50"); face.setAttribute("cy", "50");
                face.setAttribute("r", "40"); face.setAttribute("fill", "#112244");
                face.setAttribute("stroke", "#ffffff");
                var hand = document.createElementNS("http://www.w3.org/2000/svg", "path");
                hand.setAttribute("d", "M50 50 L50 20");
                hand.setAttribute("stroke", "#00ff88");
                hand.setAttribute("stroke-width", "3");
                var label = document.createElementNS("http://www.w3.org/2000/svg", "text");
                label.setAttribute("x", "50"); label.setAttribute("y", "90");
                label.setAttribute("fill", "#ffffff");
                label.setAttribute("font-size", "12");
                label.setAttribute("text-anchor", "middle");
                label.textContent = "12:00";
                svg.appendChild(face); svg.appendChild(hand); svg.appendChild(label);
                root.appendChild(svg);
              }
              Update() {
                SimVar.SetSimVarValue("L:POS_X", "meters", pos.x);
                if (this.getGameState() !== GameState.ingame) throw new Error("state");
              }
            }
            registerInstrument("clock", Clock);
          </script>"##;
        let mut instrument =
            HtmlInstrument::from_html(package, &html_path, html, 256, 256).unwrap();
        instrument.update(0.016).unwrap();
        assert!(
            instrument.canvas.lit_pixels() > 5_000,
            "{}",
            instrument.log().join("\n")
        );
    }

    #[test]
    fn color_parsing() {
        assert_eq!(parse_color("#0f8"), [0, 255, 136, 255]);
        assert_eq!(parse_color("rgb(10, 20, 30)"), [10, 20, 30, 255]);
        assert_eq!(parse_color("cyan"), [0, 255, 255, 255]);
    }
}
