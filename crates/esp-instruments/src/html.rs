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
        let bg = parse_color(background.split_whitespace().next().unwrap_or_default());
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
function __element(id) {
  if (!id) return null;
  var el = { id: id, style: {}, dataset: {}, children: [] };
  Object.defineProperty(el, 'textContent', {
    get: function() { return __host('getText', id, '', ''); },
    set: function(v) { __host('setText', id, String(v), ''); }
  });
  Object.defineProperty(el, 'innerText', {
    get: function() { return __host('getText', id, '', ''); },
    set: function(v) { __host('setText', id, String(v), ''); }
  });
  Object.defineProperty(el, 'innerHTML', {
    get: function() { return __host('getText', id, '', ''); },
    set: function(v) { __host('setHtml', id, String(v), ''); }
  });
  el.setAttribute = function(name, value) { __host('setAttr', id, name, String(value)); };
  el.getAttribute = function(name) { return null; };
  el.addEventListener = function(name, fn) {
    if (name === 'click') { (__clickHandlers[id] = __clickHandlers[id] || []).push(fn); }
  };
  el.removeEventListener = function() {};
  el.classList = { add: function() {}, remove: function() {}, toggle: function() {}, contains: function() { return false; } };
  el.querySelector = function(sel) { return __element(__host('query', sel, '', '')); };
  el.querySelectorAll = function(sel) { var found = __element(__host('query', sel, '', '')); return found ? [found] : []; };
  el.getContext = function() { return __canvasContext(id); };
  el.appendChild = function(child) { return child; };
  el.removeChild = function(child) { return child; };
  return new Proxy(el, {
    set: function(target, prop, value) {
      if (prop === 'style') { target.style = value; return true; }
      target[prop] = value;
      return true;
    },
    get: function(target, prop) {
      if (prop === 'style') {
        return new Proxy(target.style, {
          set: function(styleTarget, styleProp, styleValue) {
            styleTarget[styleProp] = styleValue;
            var cssName = String(styleProp).replace(/([A-Z])/g, '-$1').toLowerCase();
            __host('setStyle', id, cssName, String(styleValue));
            return true;
          },
          get: function(styleTarget, styleProp) {
            if (styleProp in styleTarget) return styleTarget[styleProp];
            var cssName = String(styleProp).replace(/([A-Z])/g, '-$1').toLowerCase();
            return __host('getStyle', id, cssName, '');
          }
        });
      }
      return target[prop];
    }
  });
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
  createElement: function(tag) { return __element('created-' + tag + '-' + Math.floor(Math.random()*1e9)); },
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
var Coherent = {
  call: function(name) { __host('event', 'COHERENT_' + name, '0', ''); return Promise.resolve(null); },
  on: function() {},
  trigger: function(name) { __host('event', 'COHERENT_' + name, '0', ''); }
};
function Include(path) {
  var code = __host('include', String(path), '', '');
  if (code) (0, eval)(code);
  else console.error('Include missing: ' + path);
}
function registerViewListener() { return { on: function() {}, trigger: function() {} }; }
class BaseInstrument extends Object {
  constructor() { super(); this.isInteractive = true; }
  connectedCallback() {}
  disconnectedCallback() {}
  Init() {}
  Update() {}
  onInteractionEvent() {}
  parseXMLConfig() {}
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
    fn color_parsing() {
        assert_eq!(parse_color("#0f8"), [0, 255, 136, 255]);
        assert_eq!(parse_color("rgb(10, 20, 30)"), [10, 20, 30, 255]);
        assert_eq!(parse_color("cyan"), [0, 255, 255, 255]);
    }
}
