//! Inline calculator: evaluate arithmetic typed into the search field.

struct CalcParser {
    chars: Vec<char>,
    pos: usize,
}

impl CalcParser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek();
        if c.is_some() {
            self.pos += 1;
        }
        c
    }

    fn skip_spaces(&mut self) {
        while matches!(self.peek(), Some(c) if c.is_whitespace()) {
            self.pos += 1;
        }
    }

    fn parse_expr(&mut self) -> Option<f64> {
        let mut value = self.parse_term()?;
        loop {
            self.skip_spaces();
            match self.peek() {
                Some('+') => {
                    self.next();
                    value += self.parse_term()?;
                }
                Some('-') => {
                    self.next();
                    value -= self.parse_term()?;
                }
                _ => break,
            }
        }
        Some(value)
    }

    fn parse_term(&mut self) -> Option<f64> {
        let mut value = self.parse_factor()?;
        loop {
            self.skip_spaces();
            match self.peek() {
                Some('*') => {
                    self.next();
                    value *= self.parse_factor()?;
                }
                Some('/') => {
                    self.next();
                    let rhs = self.parse_factor()?;
                    if rhs == 0.0 {
                        return None;
                    }
                    value /= rhs;
                }
                _ => break,
            }
        }
        Some(value)
    }

    fn parse_factor(&mut self) -> Option<f64> {
        self.skip_spaces();
        let mut value = match self.peek()? {
            '-' => {
                self.next();
                -self.parse_factor()?
            }
            '+' => {
                self.next();
                self.parse_factor()?
            }
            '(' => {
                self.next();
                let v = self.parse_expr()?;
                self.skip_spaces();
                if self.next() != Some(')') {
                    return None;
                }
                v
            }
            c if c.is_ascii_digit() || c == '.' => {
                let start = self.pos;
                while matches!(self.peek(), Some(c) if c.is_ascii_digit() || c == '.') {
                    self.pos += 1;
                }
                let s: String = self.chars[start..self.pos].iter().collect();
                s.parse::<f64>().ok()?
            }
            _ => return None,
        };
        // Postfix percent, possibly repeated.
        loop {
            self.skip_spaces();
            if self.peek() == Some('%') {
                self.next();
                value /= 100.0;
            } else {
                break;
            }
        }
        Some(value)
    }
}

/// Evaluate a calculator query like "5+5" or "(12.5*3)/2". Returns None for
/// anything that is not a complete arithmetic expression with an operator.
pub(crate) fn eval_calc(input: &str) -> Option<f64> {
    let cleaned: String = input
        .chars()
        .map(|c| match c {
            '×' | 'x' | 'X' => '*',
            '÷' => '/',
            '−' => '-',
            ',' => '.',
            _ => c,
        })
        .collect();
    if !cleaned.contains(|c| "+-*/%".contains(c)) {
        return None;
    }
    if cleaned.chars().any(|c| c.is_alphabetic()) {
        return None;
    }
    let mut parser = CalcParser {
        chars: cleaned.chars().collect(),
        pos: 0,
    };
    let value = parser.parse_expr()?;
    parser.skip_spaces();
    if parser.pos != parser.chars.len() || !value.is_finite() {
        return None;
    }
    Some(value)
}

pub(crate) fn format_num(v: f64) -> String {
    if v == v.trunc() && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        let s = format!("{:.10}", v);
        let s = s.trim_end_matches('0').trim_end_matches('.');
        s.to_string()
    }
}

// ---------------------------------------------------------------------------
