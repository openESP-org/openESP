//! esp-script owns the gauge and panel script interpreter.
use winnow::{
    ModalResult, Parser,
    ascii::multispace0,
    combinator::{alt, delimited},
    token::{take_until, take_while},
};

mod format;
mod macros;
pub use format::FormattedString;
pub use macros::Macros;

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum Error {
    #[error("invalid calculator syntax at byte {0}")]
    Syntax(usize),
    #[error("unsupported calculator token {0}")]
    Unsupported(String),
    #[error("unbalanced calculator conditional")]
    Conditional,
    #[error("calculator stack underflow")]
    Stack,
    #[error("calculator value has the wrong type")]
    Type,
    #[error("non-finite calculator result")]
    Number,
    #[error("unavailable calculator variable {0}")]
    Variable(String),
    #[error("calculator case index or count is out of range")]
    Case,
    #[error("calculator step limit exceeded")]
    Steps,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Number(f64),
    Text(String),
}

impl Value {
    pub fn number(&self) -> Result<f64, Error> {
        match self {
            Self::Number(value) if value.is_finite() => Ok(*value),
            Self::Number(_) => Err(Error::Number),
            _ => Err(Error::Type),
        }
    }

    pub fn text(&self) -> Result<&str, Error> {
        match self {
            Self::Text(text) => Ok(text),
            _ => Err(Error::Type),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Reference {
    pub category: char,
    pub name: String,
    pub unit: Option<String>,
}

impl Reference {
    pub fn new(category: char, name: &str, unit: Option<&str>) -> Self {
        Self {
            category: category.to_ascii_uppercase(),
            name: name.trim().to_ascii_uppercase(),
            unit: unit.map(|u| u.trim().to_ascii_lowercase()),
        }
    }

    fn parse(text: &str) -> Result<Self, Error> {
        let text = text.trim();
        let (category, name) = text
            .split_once(':')
            .ok_or_else(|| Error::Unsupported(text.into()))?;
        let mut chars = category.chars();
        let category = chars
            .next()
            .ok_or_else(|| Error::Unsupported(text.into()))?;
        if chars.next().is_some() {
            return Err(Error::Unsupported(text.into()));
        }
        let (name, unit) = name
            .split_once(',')
            .map_or((name, None), |(name, unit)| (name, Some(unit)));
        if name.trim().is_empty() {
            return Err(Error::Unsupported(text.into()));
        }
        Ok(Self::new(category, name, unit))
    }
}

pub trait Host {
    fn read(&mut self, reference: &Reference) -> Result<Value, Error>;
    fn write(&mut self, reference: &Reference, value: Value) -> Result<(), Error>;
}

#[derive(Debug)]
enum Instruction {
    Push(Value),
    Read(Reference),
    Write(Reference),
    Unary(fn(f64) -> f64),
    Binary(fn(f64, f64) -> f64),
    CompareString(bool),
    Range,
    Concat,
    StringUnary(fn(&str) -> String),
    StringLength,
    Symbol,
    FindChar,
    FindString,
    Substring,
    Backup,
    Quit,
    Chr,
    Ord,
    Duplicate,
    Pop,
    Swap,
    Clear,
    Store(usize, bool),
    Load(usize),
    Select,
    Case,
    Parameter(usize),
    Clamp,
    JumpFalse(usize),
    Jump(usize),
}

#[derive(Debug)]
pub struct Program {
    instructions: Vec<Instruction>,
}

struct Evaluation {
    stack: Vec<Value>,
    registers: [Value; 50],
    parameters: Vec<Value>,
    backup: Option<Value>,
    steps: usize,
}

/// Hard cap on executed instructions per evaluation. Goto labels make
/// real loops possible; a gauge that loops forever must error its own
/// element, never hang the panel.
const MAX_STEPS: usize = 100_000;
const MAX_STACK: usize = 4096;

impl Default for Evaluation {
    fn default() -> Self {
        Self {
            stack: Vec::new(),
            registers: std::array::from_fn(|_| Value::Number(0.0)),
            parameters: Vec::new(),
            backup: None,
            steps: 0,
        }
    }
}

#[derive(Clone, Debug)]
enum Token<'a> {
    Word(&'a str),
    Variable(&'a str),
    Text(&'a str),
    Open,
    Close,
    Comment,
}

fn token<'a>(input: &mut &'a str) -> ModalResult<Token<'a>> {
    // Comments are `(* ... *)`; shipped gauges also write `( * ... *)`.
    // An unterminated comment swallows the rest of the script instead of
    // failing the element.
    let trimmed = input.trim_start();
    if let Some(rest) = trimmed.strip_prefix(')') {
        // A stray closing parenthesis appears in shipped update scripts.
        *input = rest;
        return Ok(Token::Comment);
    }
    if let Some(rest) = trimmed.strip_prefix('(') {
        let rest = rest.trim_start();
        if let Some(body) = rest.strip_prefix('*') {
            *input = match body.find("*)") {
                Some(end) => &body[end + 2..],
                None => "",
            };
            return Ok(Token::Comment);
        }
    }
    delimited(
        multispace0,
        alt((
            delimited('(', take_until(0.., ")"), ')').map(Token::Variable),
            delimited('\'', take_until(0.., "'"), '\'').map(Token::Text),
            '{'.value(Token::Open),
            '}'.value(Token::Close),
            take_while(1.., |c: char| !c.is_whitespace() && !"(){}'".contains(c)).map(Token::Word),
        )),
        multispace0,
    )
    .parse_next(input)
}

impl Program {
    pub fn compile(source: &str) -> Result<Self, Error> {
        Self::compile_with_macros(source, &Macros::default())
    }

    pub fn compile_with_macros(source: &str, macros: &Macros) -> Result<Self, Error> {
        let expanded = macros.expand(source)?;
        let source = expanded.trim();
        let mut input = source;
        let mut tokens = Vec::new();
        while !input.is_empty() {
            let token = token(&mut input).map_err(|_| Error::Syntax(source.len() - input.len()))?;
            if !matches!(token, Token::Comment) {
                tokens.push(token);
            }
        }
        let mut instructions = Vec::new();
        let mut blocks = Vec::new();
        // Goto labels (`:900`) and the jumps (`g900`, `g:900`) that target
        // them. A jump to a missing label falls through to the end.
        let mut labels: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
        let mut gotos: Vec<(usize, usize)> = Vec::new();
        let mut index = 0;
        while index < tokens.len() {
            match &tokens[index] {
                Token::Word(word) if word.eq_ignore_ascii_case("if") => {
                    if !matches!(tokens.get(index + 1), Some(Token::Open)) {
                        return Err(Error::Conditional);
                    }
                    blocks.push(instructions.len());
                    instructions.push(Instruction::JumpFalse(0));
                    index += 1;
                }
                Token::Word(word) if word.eq_ignore_ascii_case("els") => {
                    // An `els{` whose `if{` block was already closed (or
                    // never opened) executes unconditionally; shipped
                    // gauges contain both shapes.
                    if matches!(tokens.get(index + 1), Some(Token::Open)) {
                        index += 1;
                    }
                }
                Token::Close => {
                    // A stray closing brace is ignored rather than failing
                    // the whole element.
                    if let Some(branch) = blocks.pop() {
                        if matches!(tokens.get(index + 1), Some(Token::Word(word)) if word.eq_ignore_ascii_case("els"))
                            && matches!(tokens.get(index + 2), Some(Token::Open))
                            && matches!(instructions[branch], Instruction::JumpFalse(_))
                        {
                            let jump = instructions.len();
                            instructions.push(Instruction::Jump(0));
                            instructions[branch] = Instruction::JumpFalse(instructions.len());
                            blocks.push(jump);
                            index += 2;
                        } else {
                            match instructions[branch] {
                                Instruction::JumpFalse(_) => {
                                    instructions[branch] =
                                        Instruction::JumpFalse(instructions.len())
                                }
                                Instruction::Jump(_) => {
                                    instructions[branch] = Instruction::Jump(instructions.len())
                                }
                                _ => return Err(Error::Conditional),
                            }
                        }
                    }
                }
                Token::Open => {
                    // A bare block executes unconditionally.
                }
                Token::Text(text) => {
                    instructions.push(Instruction::Push(Value::Text((*text).into())))
                }
                Token::Variable(variable) => {
                    let reference = Reference::parse(
                        variable.trim().strip_prefix('>').unwrap_or(variable.trim()),
                    )?;
                    instructions.push(if reference.category == 'F' && reference.name == "CLAMP" {
                        Instruction::Clamp
                    } else if variable.trim().starts_with('>') {
                        Instruction::Write(reference)
                    } else {
                        Instruction::Read(reference)
                    });
                }
                Token::Word(word) => {
                    // Some gauges put the unit outside the parentheses:
                    // `(A:GPS IS APPROACH ACTIVE), bool`.
                    let outside_unit = word.strip_prefix(',').and_then(|unit| {
                        if unit.is_empty() {
                            match tokens.get(index + 1) {
                                Some(Token::Word(unit)) => Some((*unit, 1)),
                                _ => None,
                            }
                        } else {
                            Some((unit, 0))
                        }
                    });
                    if let Some((unit, skip)) = outside_unit
                        && let Some(Instruction::Read(reference) | Instruction::Write(reference)) =
                            instructions.last_mut()
                        && reference.unit.is_none()
                    {
                        reference.unit = Some(unit.trim().to_ascii_lowercase());
                        index += skip;
                    } else if let Some(label) = word
                        .strip_prefix(':')
                        .and_then(|label| label.parse::<usize>().ok())
                    {
                        labels.insert(label, instructions.len());
                    } else if let Some(label) = word
                        .strip_prefix('g')
                        .or_else(|| word.strip_prefix('G'))
                        .and_then(|rest| {
                            rest.strip_prefix(':').unwrap_or(rest).parse::<usize>().ok()
                        })
                        .filter(|_| {
                            word[1..].chars().all(|c| c.is_ascii_digit() || c == ':')
                                && word.len() > 1
                        })
                    {
                        gotos.push((instructions.len(), label));
                        instructions.push(Instruction::Jump(usize::MAX));
                    } else {
                        instructions.push(operation(word)?);
                    }
                }
                Token::Comment => {}
            }
            index += 1;
        }
        // Unclosed `if{`/`els{` blocks run to the end of the script, which
        // is how FSX treats the unbalanced conditionals real gauges ship.
        for branch in blocks {
            match instructions[branch] {
                Instruction::JumpFalse(_) => {
                    instructions[branch] = Instruction::JumpFalse(instructions.len())
                }
                Instruction::Jump(_) => {
                    instructions[branch] = Instruction::Jump(instructions.len())
                }
                _ => {}
            }
        }
        for (at, label) in gotos {
            instructions[at] =
                Instruction::Jump(labels.get(&label).copied().unwrap_or(instructions.len()));
        }
        Ok(Self { instructions })
    }

    pub fn evaluate(&self, host: &mut impl Host) -> Result<Option<Value>, Error> {
        self.evaluate_with_parameters(host, &[])
    }

    /// Evaluate with MSFS input-event parameters, read as p0, p1, ...
    pub fn evaluate_with_parameters(
        &self,
        host: &mut impl Host,
        parameters: &[Value],
    ) -> Result<Option<Value>, Error> {
        let mut context = Evaluation {
            parameters: parameters.to_vec(),
            ..Evaluation::default()
        };
        self.execute(host, &mut context)?;
        Ok(context.stack.pop())
    }

    fn execute(&self, host: &mut impl Host, context: &mut Evaluation) -> Result<(), Error> {
        let stack = &mut context.stack;
        let registers = &mut context.registers;
        let mut pc = 0;
        let pop = |stack: &mut Vec<Value>| stack.pop().ok_or(Error::Stack);
        while let Some(instruction) = self.instructions.get(pc) {
            context.steps += 1;
            if context.steps > MAX_STEPS {
                return Err(Error::Steps);
            }
            if stack.len() > MAX_STACK {
                return Err(Error::Steps);
            }
            match instruction {
                Instruction::Push(value) => stack.push(value.clone()),
                Instruction::Read(reference) => stack.push(host.read(reference)?),
                Instruction::Write(reference) => {
                    let value = if reference.category == 'K' {
                        stack.pop().unwrap_or(Value::Number(0.0))
                    } else {
                        pop(stack)?
                    };
                    host.write(reference, value)?;
                }
                Instruction::Unary(op) => {
                    let value = pop(stack)?;
                    context.backup = Some(value.clone());
                    stack.push(Value::Number(op(value.number()?)));
                }
                Instruction::Binary(op) => {
                    let b = pop(stack)?;
                    let a = pop(stack)?;
                    context.backup = Some(a.clone());
                    stack.push(Value::Number(op(a.number()?, b.number()?)));
                }
                Instruction::Range => {
                    let value = pop(stack)?.number()?;
                    let high = pop(stack)?.number()?;
                    let low = pop(stack)?;
                    context.backup = Some(low.clone());
                    let low = low.number()?;
                    let inside = (low <= value && value <= high) || (high <= value && value <= low);
                    stack.push(Value::Number(if inside { 1.0 } else { 0.0 }));
                }
                Instruction::Concat => {
                    let b = pop(stack)?;
                    let a = pop(stack)?;
                    context.backup = Some(a.clone());
                    let text = format!("{}{}", a.text()?, b.text()?);
                    if text.len() > 16384 {
                        return Err(Error::Unsupported(
                            "calculator string exceeds size limit".into(),
                        ));
                    }
                    stack.push(Value::Text(text));
                }
                Instruction::StringUnary(op) => {
                    let value = pop(stack)?;
                    context.backup = Some(value.clone());
                    stack.push(Value::Text(op(value.text()?)));
                }
                Instruction::StringLength => {
                    let value = pop(stack)?;
                    context.backup = Some(value.clone());
                    stack.push(Value::Number(value.text()?.chars().count() as f64));
                }
                Instruction::Symbol => {
                    let index = pop(stack)?.number()?;
                    let value = pop(stack)?;
                    context.backup = Some(value.clone());
                    let symbol = if index >= 0.0 {
                        value
                            .text()?
                            .chars()
                            .nth(index as usize)
                            .map(String::from)
                            .unwrap_or_default()
                    } else {
                        String::new()
                    };
                    stack.push(Value::Text(symbol));
                }
                Instruction::FindChar => {
                    let needle = pop(stack)?;
                    let value = pop(stack)?;
                    context.backup = Some(value.clone());
                    let needle = match &needle {
                        Value::Text(text) => text.chars().next(),
                        Value::Number(code) => {
                            u32::try_from(*code as i64).ok().and_then(char::from_u32)
                        }
                    };
                    let found = needle
                        .and_then(|needle| value.text().ok()?.chars().position(|c| c == needle));
                    stack.push(Value::Number(found.map_or(-1.0, |index| index as f64)));
                }
                Instruction::FindString => {
                    let haystack = pop(stack)?;
                    let needle = pop(stack)?;
                    context.backup = Some(needle.clone());
                    let found = haystack
                        .text()?
                        .find(needle.text()?)
                        .map(|byte| haystack.text().unwrap()[..byte].chars().count());
                    stack.push(Value::Number(found.map_or(-1.0, |index| index as f64)));
                }
                Instruction::Substring => {
                    let haystack = pop(stack)?;
                    let needle = pop(stack)?;
                    context.backup = Some(needle.clone());
                    let haystack = haystack.text()?;
                    let rest = match haystack.find(needle.text()?) {
                        Some(at) => &haystack[at + needle.text()?.len()..],
                        None => haystack,
                    };
                    stack.push(Value::Text(rest.to_owned()));
                }
                Instruction::Backup => {
                    stack.push(context.backup.clone().unwrap_or(Value::Number(0.0)));
                }
                Instruction::Quit => return Ok(()),
                Instruction::Chr => {
                    let value = pop(stack)?;
                    context.backup = Some(value.clone());
                    let symbol = u32::try_from(value.number()? as i64)
                        .ok()
                        .and_then(char::from_u32)
                        .map(String::from)
                        .unwrap_or_default();
                    stack.push(Value::Text(symbol));
                }
                Instruction::Ord => {
                    let value = pop(stack)?;
                    context.backup = Some(value.clone());
                    let code = value
                        .text()?
                        .chars()
                        .next()
                        .map_or(0.0, |c| f64::from(c as u32));
                    stack.push(Value::Number(code));
                }
                Instruction::CompareString(insensitive) => {
                    let Value::Text(b) = pop(stack)? else {
                        return Err(Error::Type);
                    };
                    let Value::Text(a) = pop(stack)? else {
                        return Err(Error::Type);
                    };
                    let order = if *insensitive {
                        a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase())
                    } else {
                        a.cmp(&b)
                    };
                    stack.push(Value::Number(match order {
                        std::cmp::Ordering::Less => -1.0,
                        std::cmp::Ordering::Equal => 0.0,
                        std::cmp::Ordering::Greater => 1.0,
                    }));
                }
                Instruction::Duplicate => stack.push(stack.last().ok_or(Error::Stack)?.clone()),
                Instruction::Pop => {
                    pop(stack)?;
                }
                Instruction::Swap => {
                    let length = stack.len();
                    if length < 2 {
                        return Err(Error::Stack);
                    }
                    stack.swap(length - 1, length - 2);
                }
                Instruction::Clear => stack.clear(),
                Instruction::Store(index, remove) => {
                    registers[*index] = stack.last().ok_or(Error::Stack)?.clone();
                    if *remove {
                        pop(stack)?;
                    }
                }
                Instruction::Load(index) => stack.push(registers[*index].clone()),
                Instruction::Parameter(index) => stack.push(
                    context
                        .parameters
                        .get(*index)
                        .cloned()
                        .unwrap_or(Value::Number(0.0)),
                ),
                Instruction::Clamp => {
                    let high = pop(stack)?.number()?;
                    let low = pop(stack)?.number()?;
                    let value = pop(stack)?.number()?;
                    stack.push(Value::Number(value.clamp(low.min(high), low.max(high))));
                }
                Instruction::Select => {
                    let condition = pop(stack)?.number()?;
                    let b = pop(stack)?;
                    let a = pop(stack)?;
                    stack.push(if condition != 0.0 { a } else { b });
                }
                Instruction::Case => {
                    let index = pop(stack)?.number()?.floor();
                    let count = pop(stack)?.number()?;
                    if count < 1.0
                        || count.fract() != 0.0
                        || count > stack.len() as f64
                        || index < 0.0
                        || index >= count
                    {
                        return Err(Error::Case);
                    }
                    let start = stack.len() - count as usize;
                    let value = stack[stack.len() - 1 - index as usize].clone();
                    stack.truncate(start);
                    stack.push(value);
                }
                Instruction::JumpFalse(target) => {
                    if pop(stack)?.number()? == 0.0 {
                        pc = *target;
                        continue;
                    }
                }
                Instruction::Jump(target) => {
                    pc = *target;
                    continue;
                }
            }
            if let Some(Value::Number(value)) = stack.last()
                && !value.is_finite()
            {
                return Err(Error::Number);
            }
            pc += 1;
        }
        Ok(())
    }
}

fn operation(word: &str) -> Result<Instruction, Error> {
    let lower = word.to_ascii_lowercase();
    let instruction = match lower.as_str() {
        "+" => Instruction::Binary(|a, b| a + b),
        "++" => Instruction::Unary(|a| a + 1.0),
        "--" => Instruction::Unary(|a| a - 1.0),
        "-" => Instruction::Binary(|a, b| a - b),
        "*" => Instruction::Binary(|a, b| a * b),
        "/" => Instruction::Binary(|a, b| a / b),
        "%" => Instruction::Binary(|a, b| a % b),
        "&" => Instruction::Binary(|a, b| bitwise(a, b, |a, b| a & b)),
        "|" => Instruction::Binary(|a, b| bitwise(a, b, |a, b| a | b)),
        "^" => Instruction::Binary(|a, b| bitwise(a, b, |a, b| a ^ b)),
        "~" => Instruction::Unary(|a| bitwise(a, -1.0, |a, b| a ^ b)),
        "<<" => Instruction::Binary(|a, b| shift(a, b, true)),
        ">>" => Instruction::Binary(|a, b| shift(a, b, false)),
        "min" => Instruction::Binary(f64::min),
        "max" => Instruction::Binary(f64::max),
        "pow" => Instruction::Binary(f64::powf),
        "log" => Instruction::Binary(f64::log),
        "div" => Instruction::Binary(|a, b| (a / b).trunc()),
        "==" => Instruction::Binary(|a, b| if a == b { 1.0 } else { 0.0 }),
        "!=" | "<>" => Instruction::Binary(|a, b| if a != b { 1.0 } else { 0.0 }),
        "<" => Instruction::Binary(|a, b| if a < b { 1.0 } else { 0.0 }),
        ">" => Instruction::Binary(|a, b| if a > b { 1.0 } else { 0.0 }),
        "<=" => Instruction::Binary(|a, b| if a <= b { 1.0 } else { 0.0 }),
        ">=" => Instruction::Binary(|a, b| if a >= b { 1.0 } else { 0.0 }),
        "and" | "&&" => Instruction::Binary(|a, b| if a != 0.0 && b != 0.0 { 1.0 } else { 0.0 }),
        "or" | "||" => Instruction::Binary(|a, b| if a != 0.0 || b != 0.0 { 1.0 } else { 0.0 }),
        "!" | "not" => Instruction::Unary(|a| if a == 0.0 { 1.0 } else { 0.0 }),
        "/-/" | "neg" => Instruction::Unary(|a| -a),
        "abs" => Instruction::Unary(f64::abs),
        "sqrt" => Instruction::Unary(f64::sqrt),
        "sin" => Instruction::Unary(f64::sin),
        "cos" => Instruction::Unary(f64::cos),
        "tan" | "tg" => Instruction::Unary(f64::tan),
        "ctg" => Instruction::Unary(|a| 1.0 / a.tan()),
        "asin" => Instruction::Unary(f64::asin),
        "acos" => Instruction::Unary(f64::acos),
        "atan" | "atg" => Instruction::Unary(f64::atan),
        "atg2" => Instruction::Binary(f64::atan2),
        "dgrd" => Instruction::Unary(f64::to_radians),
        "rddg" => Instruction::Unary(f64::to_degrees),
        "flr" => Instruction::Unary(f64::floor),
        "int" => Instruction::Unary(f64::floor),
        "near" => Instruction::Unary(|a| (a + 0.5).floor()),
        "ceil" => Instruction::Unary(f64::ceil),
        "sqr" => Instruction::Unary(|a| a * a),
        "exp" => Instruction::Unary(f64::exp),
        "ln" => Instruction::Unary(f64::ln),
        "lg" => Instruction::Unary(f64::log10),
        "dnor" | "d360" | "rdeg" => Instruction::Unary(|a| a.rem_euclid(360.0)),
        "rnor" => Instruction::Unary(|a| a.rem_euclid(std::f64::consts::TAU)),
        "pi" => Instruction::Push(Value::Number(std::f64::consts::PI)),
        "d" => Instruction::Duplicate,
        "p" => Instruction::Pop,
        "r" => Instruction::Swap,
        "c" => Instruction::Clear,
        "rng" => Instruction::Range,
        "scat" => Instruction::Concat,
        "lc" => Instruction::StringUnary(|text| text.to_ascii_lowercase()),
        "uc" | "cap" => Instruction::StringUnary(|text| text.to_ascii_uppercase()),
        "chr" => Instruction::Chr,
        "ord" => Instruction::Ord,
        "slen" => Instruction::StringLength,
        "symb" => Instruction::Symbol,
        "schr" => Instruction::FindChar,
        "sstr" => Instruction::FindString,
        "ssub" => Instruction::Substring,
        "b" => Instruction::Backup,
        "quit" => Instruction::Quit,
        // Shipped gauges write `lo` for register load `l0` (sp0/sp1/lo/l1).
        "lo" => Instruction::Load(0),
        "scmp" => Instruction::CompareString(false),
        "scmi" => Instruction::CompareString(true),
        "?" => Instruction::Select,
        "case" => Instruction::Case,
        _ => {
            if let Some(index) = word
                .strip_prefix('p')
                .and_then(|s| s.parse::<usize>().ok())
                .filter(|&i| i < 16)
            {
                return Ok(Instruction::Parameter(index));
            }
            for (prefix, remove, load) in
                [("sp", true, false), ("s", false, false), ("l", false, true)]
            {
                if let Some(index) = word
                    .strip_prefix(prefix)
                    .and_then(|s| s.parse::<usize>().ok())
                    .filter(|&i| i < 50)
                {
                    return Ok(if load {
                        Instruction::Load(index)
                    } else {
                        Instruction::Store(index, remove)
                    });
                }
            }
            let number =
                if let Some(hex) = word.strip_prefix("0x").or_else(|| word.strip_prefix("0X")) {
                    u32::from_str_radix(hex, 16).map(f64::from).ok()
                } else if word.len() > 1
                    && word.starts_with('0')
                    && word.bytes().all(|b| b.is_ascii_digit())
                {
                    u32::from_str_radix(word, 8).map(f64::from).ok()
                } else {
                    word.parse::<f64>().ok()
                };
            let Some(value) = number else {
                return Err(Error::Unsupported(word.into()));
            };
            if !value.is_finite() {
                return Err(Error::Number);
            }
            Instruction::Push(Value::Number(value))
        }
    };
    Ok(instruction)
}

fn bitwise(a: f64, b: f64, operation: fn(i32, i32) -> i32) -> f64 {
    match (integer(a), integer(b)) {
        (Some(a), Some(b)) => f64::from(operation(a, b)),
        _ => f64::NAN,
    }
}

fn integer(value: f64) -> Option<i32> {
    (value >= f64::from(i32::MIN) && value <= f64::from(u32::MAX))
        .then_some(value.trunc() as i64 as i32)
}

fn shift(value: f64, count: f64, left: bool) -> f64 {
    if count.fract() != 0.0 || !(0.0..32.0).contains(&count) {
        return f64::NAN;
    }
    integer(value).map_or(f64::NAN, |value| {
        f64::from(if left {
            value.wrapping_shl(count as u32)
        } else {
            value.wrapping_shr(count as u32)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Default)]
    struct Variables(std::collections::HashMap<Reference, Value>);
    impl Host for Variables {
        fn read(&mut self, r: &Reference) -> Result<Value, Error> {
            self.0
                .get(r)
                .cloned()
                .ok_or_else(|| Error::Variable(r.name.clone()))
        }
        fn write(&mut self, r: &Reference, v: Value) -> Result<(), Error> {
            self.0.insert(r.clone(), v);
            Ok(())
        }
    }
    fn number(code: &str) -> f64 {
        Program::compile(code)
            .unwrap()
            .evaluate(&mut Variables::default())
            .unwrap()
            .unwrap()
            .number()
            .unwrap()
    }
    #[test]
    fn evaluates_input_parameters_and_clamp() {
        let program = Program::compile("p0 0 2 (F:Clamp)").unwrap();
        let value = program
            .evaluate_with_parameters(&mut Variables::default(), &[Value::Number(5.0)])
            .unwrap()
            .unwrap();
        assert_eq!(value, Value::Number(2.0));
    }
    #[test]
    fn evaluates_nested_conditions_and_adjacent_braces() {
        assert_eq!(number("1 if{0 if{2}els{3}}els{4}"), 3.0);
        assert_eq!(number("0 if{1 0 /}els{7}"), 7.0);
        assert_eq!(number("0 if{ 99 } 3"), 3.0);
    }
    #[test]
    fn evaluates_sdk_stack_register_and_number_rules() {
        assert_eq!(number("022 0x10 + 5E-1 +"), 34.5);
        assert_eq!(number("1 2 3 s0 l0 + + +"), 9.0);
        assert_eq!(number("5 sp49 2 l49 *"), 10.0);
        assert_eq!(number("'left' 'Left' scmi 0 =="), 1.0);
        assert_eq!(number("10 20 1 ?"), 10.0);
        assert_eq!(number("-1.1 int"), -2.0);
        assert_eq!(number("-4.5 near"), -4.0);
        assert_eq!(number("50 40 30 20 10 5 2.5 case"), 30.0);
        assert_eq!(number("5 ~"), -6.0);
        assert_eq!(number("5 3 <<"), 40.0);
        assert_eq!(number("5 3 >>"), 0.0);
        assert_eq!(number("-8 2 >>"), -2.0);
        assert_eq!(
            Program::compile("1 32 <<")
                .unwrap()
                .evaluate(&mut Variables::default()),
            Err(Error::Number)
        );
    }

    #[test]
    fn evaluates_master_caution_bitmask() {
        let current = Reference::new('L', "Current cautions", Some("mask"));
        let acknowledged = Reference::new('L', "Acq cautions", Some("mask"));
        let mut host = Variables::default();
        host.0.insert(current, Value::Number(5.0));
        host.0.insert(acknowledged.clone(), Value::Number(1.0));
        let code = "(L:Current cautions, mask) s0 (L:Acq cautions, mask) s1 & (>L:Acq cautions, mask) l0 l1 ~ & 0 !=";
        assert_eq!(
            Program::compile(code).unwrap().evaluate(&mut host).unwrap(),
            Some(Value::Number(1.0))
        );
        assert_eq!(host.0[&acknowledged], Value::Number(1.0));
    }
    #[test]
    fn reads_and_writes_variables_without_silent_defaults() {
        let program = Program::compile("42 (>L:VALUE,number) (L:value, number) 2 /").unwrap();
        assert_eq!(
            program.evaluate(&mut Variables::default()).unwrap(),
            Some(Value::Number(21.0))
        );
        assert!(
            Program::compile("(A:missing,bool)")
                .unwrap()
                .evaluate(&mut Variables::default())
                .is_err()
        );
    }
    #[test]
    fn key_events_accept_an_optional_value() {
        let mut host = Variables::default();
        Program::compile("(>K:TOGGLE_FLIGHT_DIRECTOR) 200 (>K:ADF_CARD_SET)")
            .unwrap()
            .evaluate(&mut host)
            .unwrap();
        assert_eq!(
            host.0[&Reference::new('K', "TOGGLE_FLIGHT_DIRECTOR", None)],
            Value::Number(0.0)
        );
        assert_eq!(
            host.0[&Reference::new('K', "ADF_CARD_SET", None)],
            Value::Number(200.0)
        );
        assert!(
            Program::compile("(>L:VALUE)")
                .unwrap()
                .evaluate(&mut host)
                .is_err()
        );
    }

    #[test]
    fn accepts_whitespace_inside_variable_references() {
        let mut host = Variables::default();
        Program::compile(
            "1 (> K:BAROMETRIC_STD_PRESSURE,number) 42 ( > L:VALUE, number ) ( L:value, number )",
        )
        .unwrap()
        .evaluate(&mut host)
        .unwrap();
        assert_eq!(
            host.0[&Reference::new('K', "BAROMETRIC_STD_PRESSURE", Some("number"))],
            Value::Number(1.0)
        );
        assert_eq!(
            host.0[&Reference::new('L', "VALUE", Some("number"))],
            Value::Number(42.0)
        );
        assert!(Program::compile("( A B:VALUE, number )").is_err());
        assert!(Program::compile("( > :VALUE )").is_err());
    }

    #[test]
    fn ignores_comments_without_changing_strings_or_branches() {
        assert_eq!(number("1 (* ignored ) { + (A:MISSING,bool) *) 2 +"), 3.0);
        assert_eq!(number("0 if{ 1 } (* between branches *) els{ 2 }"), 2.0);
        assert_eq!(number("(* first *)(* second *)4"), 4.0);
        assert_eq!(
            Program::compile("'(* literal *)'")
                .unwrap()
                .evaluate(&mut Variables::default())
                .unwrap(),
            Some(Value::Text("(* literal *)".into()))
        );
        assert_eq!(number("1 (* unterminated"), 1.0);
        assert_eq!(number("( * spaced comment *) 7"), 7.0);
    }

    #[test]
    fn evaluates_range_string_and_backup_operators() {
        assert_eq!(number("45 90 60 rng"), 1.0);
        assert_eq!(number("45 90 20 rng"), 0.0);
        assert_eq!(number("90 45 60 rng"), 1.0);
        assert_eq!(number("'AWNVM' 'W' ord schr"), 1.0);
        assert_eq!(number("'abc' 1 symb slen"), 1.0);
        assert_eq!(number("'cd' 'abcde' sstr"), 2.0);
        assert_eq!(number("5 neg b +"), 0.0);
        assert_eq!(number("10 sp0 20 sp1 lo l1 +"), 30.0);
        let program = Program::compile("'A      ' 'KJFK' scat").unwrap();
        assert_eq!(
            program.evaluate(&mut Variables::default()).unwrap(),
            Some(Value::Text("A      KJFK".into()))
        );
    }

    #[test]
    fn goto_labels_quit_and_step_cap() {
        assert_eq!(number("1 g0 2 :0 3 +"), 4.0);
        assert_eq!(number("1 g:900 2 :900"), 1.0);
        assert_eq!(number("0 sp0 :1 l0 ++ s0 l0 5 < if{ g1 } l0"), 5.0);
        assert_eq!(number("7 quit 9"), 7.0);
        assert_eq!(number("7 g99 9"), 7.0);
        assert_eq!(
            Program::compile(":0 g0")
                .unwrap()
                .evaluate(&mut Variables::default()),
            Err(Error::Steps)
        );
    }

    #[test]
    fn tolerates_unbalanced_conditionals() {
        assert_eq!(number("1 if{ 2"), 2.0);
        assert_eq!(
            Program::compile("0 if{ 2")
                .unwrap()
                .evaluate(&mut Variables::default())
                .unwrap(),
            None
        );
        assert_eq!(number("3 }"), 3.0);
        assert_eq!(number("els{ 4 }"), 4.0);
        assert_eq!(number("1 if{ 2 } els{ 3"), 2.0);
    }

    #[test]
    fn expands_gauge_macros() {
        let mut macros = Macros::default();
        macros.insert("RangeMiles", "320 160 80 40 20 10 6 (L:Scale, number) case");
        macros.insert("c", "C:fs9gps");
        let mut host = Variables::default();
        host.0.insert(
            Reference::new('L', "Scale", Some("number")),
            Value::Number(2.0),
        );
        assert_eq!(
            Program::compile_with_macros("@RangeMiles 2 /", &macros)
                .unwrap()
                .evaluate(&mut host)
                .unwrap(),
            Some(Value::Number(20.0))
        );
        assert!(Program::compile_with_macros("(@c:FlightPlanIdent, string)", &macros).is_ok());
    }

    #[test]
    fn rejects_malformed_unsupported_and_invalid_execution() {
        for code in ["(A:x", "'x", "s50", "NaN", "while"] {
            assert!(Program::compile(code).is_err(), "{code}");
        }
        for code in ["+", "1 0 /", "'x' 1 +", "-1 sqrt", "1 if{p}"] {
            assert!(
                Program::compile(code)
                    .unwrap()
                    .evaluate(&mut Variables::default())
                    .is_err(),
                "{code}"
            );
        }
    }
}
