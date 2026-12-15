use crate::Error;
use std::collections::HashMap;

/// Gauge `<Macro>` definitions. Expansion is textual, like FSX: `@Name`
/// pastes the macro body, `@Name(a, b)` pastes it with `@1`, `@2`, ...
/// replaced by the arguments. Bodies may reference other macros, and a
/// one-letter macro such as `@c:FlightPlanIdent` (macro `c` = `C:fs9gps`)
/// expands inside a variable reference.
#[derive(Clone, Debug, Default)]
pub struct Macros {
    definitions: HashMap<String, String>,
}

const MAX_DEPTH: usize = 16;
const MAX_EXPANDED: usize = 1024 * 1024;

impl Macros {
    pub fn insert(&mut self, name: &str, value: &str) {
        let name = name.trim().to_ascii_lowercase();
        if !name.is_empty() {
            self.definitions.insert(name, value.to_owned());
        }
    }

    pub fn is_empty(&self) -> bool {
        self.definitions.is_empty()
    }

    pub fn expand(&self, source: &str) -> Result<String, Error> {
        if self.definitions.is_empty() || !source.contains('@') {
            return Ok(source.to_owned());
        }
        let mut names: Vec<&str> = self.definitions.keys().map(String::as_str).collect();
        names.sort_by_key(|name| std::cmp::Reverse(name.len()));
        self.expand_inner(source, &names, 0)
    }

    fn expand_inner(&self, source: &str, names: &[&str], depth: usize) -> Result<String, Error> {
        if depth > MAX_DEPTH {
            return Err(Error::Unsupported("gauge macro expansion loop".into()));
        }
        let mut output = String::with_capacity(source.len());
        let mut rest = source;
        let mut state = Scan::Normal;
        while let Some(at) = rest.find('@') {
            let (before, after) = rest.split_at(at);
            state = scan(before, state);
            output.push_str(before);
            if output.len() > MAX_EXPANDED {
                return Err(Error::Unsupported("gauge macro expansion too large".into()));
            }
            let after = &after[1..];
            // Do not expand inside quoted strings or comments.
            if matches!(state, Scan::Quote | Scan::Comment | Scan::CommentStar) {
                output.push('@');
                rest = after;
                continue;
            }
            let Some(name) = names.iter().find(|name| {
                after
                    .get(..name.len())
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case(name))
                    && after[name.len()..]
                        .chars()
                        .next()
                        .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_')
            }) else {
                output.push('@');
                rest = after;
                continue;
            };
            let body = &self.definitions[*name];
            let tail = &after[name.len()..];
            let (arguments, tail) = match tail.strip_prefix('(') {
                Some(inner) => match split_arguments(inner) {
                    Some((arguments, tail)) => (arguments, tail),
                    None => (Vec::new(), tail),
                },
                None => (Vec::new(), tail),
            };
            let substituted = substitute(body, &arguments);
            output.push_str(&self.expand_inner(&substituted, names, depth + 1)?);
            rest = tail;
        }
        output.push_str(rest);
        if output.len() > MAX_EXPANDED {
            return Err(Error::Unsupported("gauge macro expansion too large".into()));
        }
        Ok(output)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Scan {
    Normal,
    Quote,
    MaybeComment,
    Comment,
    CommentStar,
}

fn scan(text: &str, mut state: Scan) -> Scan {
    for character in text.chars() {
        state = match (state, character) {
            (Scan::Quote, '\'') => Scan::Normal,
            (Scan::Quote, _) => Scan::Quote,
            (Scan::Comment, '*') => Scan::CommentStar,
            (Scan::Comment, _) => Scan::Comment,
            (Scan::CommentStar, ')') => Scan::Normal,
            (Scan::CommentStar, '*') => Scan::CommentStar,
            (Scan::CommentStar, _) => Scan::Comment,
            (Scan::MaybeComment, '*') => Scan::Comment,
            (Scan::MaybeComment, c) if c.is_whitespace() => Scan::MaybeComment,
            (_, '\'') => Scan::Quote,
            (_, '(') => Scan::MaybeComment,
            _ => Scan::Normal,
        };
    }
    state
}

/// Split `a, (b, c), 'd,e') rest` into arguments and the text after `)`.
fn split_arguments(inner: &str) -> Option<(Vec<String>, &str)> {
    let mut arguments = Vec::new();
    let mut depth = 0usize;
    let mut quoted = false;
    let mut start = 0;
    for (index, character) in inner.char_indices() {
        match character {
            '\'' => quoted = !quoted,
            '(' if !quoted => depth += 1,
            ')' if !quoted && depth == 0 => {
                arguments.push(inner[start..index].trim().to_owned());
                return Some((arguments, &inner[index + 1..]));
            }
            ')' if !quoted => depth -= 1,
            ',' if !quoted && depth == 0 => {
                arguments.push(inner[start..index].trim().to_owned());
                start = index + 1;
            }
            _ => {}
        }
    }
    None
}

fn substitute(body: &str, arguments: &[String]) -> String {
    if arguments.is_empty() || !body.contains('@') {
        return body.to_owned();
    }
    let mut output = String::with_capacity(body.len());
    let mut rest = body;
    while let Some(at) = rest.find('@') {
        output.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        match after.chars().next().and_then(|c| c.to_digit(10)) {
            Some(digit) if digit >= 1 => {
                output.push_str(
                    arguments
                        .get(digit as usize - 1)
                        .map_or("0", String::as_str),
                );
                rest = &after[1..];
            }
            _ => {
                output.push('@');
                rest = after;
            }
        }
    }
    output.push_str(rest);
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    fn macros(pairs: &[(&str, &str)]) -> Macros {
        let mut macros = Macros::default();
        for (name, value) in pairs {
            macros.insert(name, value);
        }
        macros
    }

    #[test]
    fn expands_plain_parameterised_and_nested_macros() {
        let macros = macros(&[
            ("RangeMiles", "320 160 80 (L:Scale) case"),
            ("c", "C:fs9gps"),
            ("double", "@1 @1 +"),
            ("quad", "@double(@1) @double(@1) +"),
        ]);
        assert_eq!(
            macros.expand("@RangeMiles 2 /").unwrap(),
            "320 160 80 (L:Scale) case 2 /"
        );
        assert_eq!(
            macros.expand("(@c:FlightPlanIdent, string)").unwrap(),
            "(C:fs9gps:FlightPlanIdent, string)"
        );
        assert_eq!(
            macros.expand("@double((L:x, number))").unwrap(),
            "(L:x, number) (L:x, number) +"
        );
        assert_eq!(macros.expand("@quad(3)").unwrap(), "3 3 + 3 3 + +");
        assert_eq!(macros.expand("@unknown 1").unwrap(), "@unknown 1");
        assert_eq!(macros.expand("'@RangeMiles'").unwrap(), "'@RangeMiles'");
        assert_eq!(
            macros.expand("(* @RangeMiles *) 1").unwrap(),
            "(* @RangeMiles *) 1"
        );
    }

    #[test]
    fn rejects_recursive_macros() {
        let macros = macros(&[("a", "@b"), ("b", "@a")]);
        assert!(macros.expand("@a").is_err());
    }
}
