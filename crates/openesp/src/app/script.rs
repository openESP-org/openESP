use anyhow::{Context, Result, ensure};
use std::path::Path;

/// One timed action from a systems script. Times are sim seconds
/// since the flight loaded; the script runner advances one sim
/// second per rendered frame so a cold start to takeoff replays
/// deterministically for screenshots and logs.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Event {
        name: String,
        value: f64,
    },
    /// Click in 2D panel window image coordinates.
    Click {
        x: f64,
        y: f64,
    },
    /// Enter a flight plan route by ident, planner style.
    Route(Vec<String>),
    DirectTo(String),
    Log,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Timed {
    pub at: f64,
    pub action: Action,
}

pub fn load(path: &Path) -> Result<Vec<Timed>> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("reading script {}", path.display()))?;
    parse(&text)
}

pub fn parse(text: &str) -> Result<Vec<Timed>> {
    let mut actions = Vec::new();
    for (line, raw) in text.lines().enumerate() {
        let raw = raw.split('#').next().unwrap_or_default().trim();
        if raw.is_empty() {
            continue;
        }
        let mut fields = raw.split_whitespace();
        let at: f64 = fields
            .next()
            .context("script line has no time")?
            .parse()
            .with_context(|| format!("script line {} time", line + 1))?;
        ensure!(at.is_finite() && at >= 0.0, "script line {} time", line + 1);
        let action = match fields.next() {
            Some("event") => {
                let spec = fields.next().context("script event has no name")?;
                let (name, value) = spec.split_once('=').unwrap_or((spec, "0"));
                Action::Event {
                    name: name.to_ascii_uppercase(),
                    value: value.parse().context("script event value")?,
                }
            }
            Some("click") => Action::Click {
                x: fields.next().context("script click x")?.parse()?,
                y: fields.next().context("script click y")?.parse()?,
            },
            Some("route") => {
                Action::Route(fields.map(|field| field.to_ascii_uppercase()).collect())
            }
            Some("directto") => Action::DirectTo(
                fields
                    .next()
                    .context("script directto has no ident")?
                    .to_ascii_uppercase(),
            ),
            Some("log") => Action::Log,
            other => anyhow::bail!("script line {}: unknown action {other:?}", line + 1),
        };
        actions.push(Timed { at, action });
    }
    actions.sort_by(|a, b| a.at.total_cmp(&b.at));
    Ok(actions)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_timed_actions() {
        let actions =
            parse("5 event TOGGLE_MASTER_BATTERY\n# note\n2 log\n9 click 10 20\n").unwrap();
        assert_eq!(actions[0].at, 2.0);
        assert_eq!(
            actions[1].action,
            Action::Event {
                name: "TOGGLE_MASTER_BATTERY".into(),
                value: 0.0
            }
        );
        assert_eq!(actions[2].action, Action::Click { x: 10.0, y: 20.0 });
    }
}
