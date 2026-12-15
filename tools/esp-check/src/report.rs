use crate::compat::{Feature, Matrix};
use std::io::Write;

pub struct Report<'a> {
    out: &'a mut dyn Write,
    pub failures: usize,
    pub warnings: usize,
    matrix: Matrix,
}

impl<'a> Report<'a> {
    pub fn new(out: &'a mut dyn Write) -> Self {
        Self {
            out,
            failures: 0,
            warnings: 0,
            matrix: Matrix::default(),
        }
    }

    pub fn line(&mut self, indent: &str, text: &str) {
        let _ = writeln!(self.out, "{indent}{text}");
    }

    pub fn failure(&mut self, indent: &str, text: &str) {
        self.failures += 1;
        self.line(indent, &format!("error: {text}"));
    }

    pub fn warning(&mut self, indent: &str, text: &str) {
        self.warnings += 1;
        self.line(indent, &format!("warning: {text}"));
    }

    pub fn record(&mut self, feature: Feature) {
        self.matrix.record(feature);
    }

    /// Print the compatibility matrix for the package just checked
    /// and reset it for the next path.
    pub fn print_matrix(&mut self) {
        if self.matrix.is_empty() {
            return;
        }
        let (lines, warnings) = self.matrix.render();
        for line in lines {
            self.line("  ", &line);
        }
        for warning in warnings {
            self.warning("  ", &warning);
        }
        self.matrix = Matrix::default();
    }
}
