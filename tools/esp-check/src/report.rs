use std::io::Write;

pub struct Report<'a> {
    out: &'a mut dyn Write,
    pub failures: usize,
    pub warnings: usize,
}

impl<'a> Report<'a> {
    pub fn new(out: &'a mut dyn Write) -> Self {
        Self {
            out,
            failures: 0,
            warnings: 0,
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
}
