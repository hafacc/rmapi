//! the arithmetic a template's numbers are written in, read as JavaScript reads it

use super::LayoutError;

/// how deep parentheses, signs and conditions may nest
const MAX_DEPTH: usize = 64;

/// the values the names of an expression stand for
pub(super) trait Names {
    /// the value of `name`, if it has one
    fn value(&self, name: &str) -> Option<f64>;
}

/// `text` worked out against `names`
///
/// # Errors
/// [`LayoutError::Undefined`] for a name `names` lacks, and [`LayoutError::Malformed`] for
/// anything else that is not an expression, or nests deeper than [`MAX_DEPTH`].
pub(super) fn evaluate(text: &str, names: &impl Names) -> Result<f64, LayoutError> {
    let mut reader = Reader {
        tokens: tokens(text)?,
        at: 0,
        depth: 0,
        names,
    };
    let value = reader.conditional()?;
    if reader.at == reader.tokens.len() {
        Ok(value)
    } else {
        Err(LayoutError::Malformed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Token<'text> {
    Number(f64),
    Name(&'text str),
    Symbol(&'static str),
}

/// the operators, longest first so `===` is not read as `==` and `=`
const SYMBOLS: [&str; 20] = [
    "===", "!==", "==", "!=", "<=", ">=", "&&", "||", "<", ">", "+", "-", "*", "/", "%", "(", ")",
    "?", ":", "!",
];

fn is_name_start(found: char) -> bool {
    found.is_alphabetic() || found == '_' || found == '$'
}

fn is_name_part(found: char) -> bool {
    found.is_alphanumeric() || found == '_' || found == '$'
}

fn tokens(text: &str) -> Result<Vec<Token<'_>>, LayoutError> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        if first.is_whitespace() {
            rest = rest.trim_start();
        } else if first.is_ascii_digit()
            || (first == '.'
                && rest
                    .chars()
                    .nth(1)
                    .is_some_and(|next| next.is_ascii_digit()))
        {
            let end = number_end(rest);
            let (number, after) = rest.split_at_checked(end).ok_or(LayoutError::Malformed)?;
            found.push(Token::Number(
                number.parse().map_err(|_| LayoutError::Malformed)?,
            ));
            rest = after;
        } else if is_name_start(first) {
            let end = rest
                .char_indices()
                .find(|(_, next)| !is_name_part(*next))
                .map_or(rest.len(), |(at, _)| at);
            let (name, after) = rest.split_at_checked(end).ok_or(LayoutError::Malformed)?;
            found.push(Token::Name(name));
            rest = after;
        } else {
            let symbol = SYMBOLS
                .into_iter()
                .find(|symbol| rest.starts_with(symbol))
                .ok_or(LayoutError::Malformed)?;
            found.push(Token::Symbol(symbol));
            rest = rest.get(symbol.len()..).unwrap_or_default();
        }
    }
    Ok(found)
}

/// where the number at the start of `text` ends: digits and points, then an exponent
fn number_end(text: &str) -> usize {
    let bytes = text.as_bytes();
    let digits = |from: usize| {
        bytes
            .get(from..)
            .unwrap_or_default()
            .iter()
            .take_while(|byte| byte.is_ascii_digit() || **byte == b'.')
            .count()
            .saturating_add(from)
    };
    let end = digits(0);
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(
            bytes.get(end.saturating_add(1)),
            Some(b'+' | b'-')
        ));
        let first = end.saturating_add(1).saturating_add(sign);
        if bytes.get(first).is_some_and(u8::is_ascii_digit) {
            return bytes
                .get(first..)
                .unwrap_or_default()
                .iter()
                .take_while(|byte| byte.is_ascii_digit())
                .count()
                .saturating_add(first);
        }
    }
    end
}

const fn truth(value: bool) -> f64 {
    if value { 1.0 } else { 0.0 }
}

fn truthy(value: f64) -> bool {
    value != 0.0 && !value.is_nan()
}

struct Reader<'text, 'names, N> {
    tokens: Vec<Token<'text>>,
    at: usize,
    depth: usize,
    names: &'names N,
}

impl<N: Names> Reader<'_, '_, N> {
    fn takes(&mut self, symbol: &str) -> bool {
        let found =
            matches!(self.tokens.get(self.at), Some(Token::Symbol(next)) if *next == symbol);
        if found {
            self.at = self.at.saturating_add(1);
        }
        found
    }

    fn takes_any(&mut self, symbols: &[&'static str]) -> Option<&'static str> {
        match self.tokens.get(self.at) {
            Some(Token::Symbol(next)) if symbols.contains(next) => {
                self.at = self.at.saturating_add(1);
                Some(next)
            }
            _ => None,
        }
    }

    const fn deeper(&mut self) -> Result<(), LayoutError> {
        self.depth = self.depth.saturating_add(1);
        if self.depth > MAX_DEPTH {
            Err(LayoutError::Malformed)
        } else {
            Ok(())
        }
    }

    fn conditional(&mut self) -> Result<f64, LayoutError> {
        self.deeper()?;
        let condition = self.or()?;
        let value = if self.takes("?") {
            let if_true = self.conditional()?;
            if !self.takes(":") {
                return Err(LayoutError::Malformed);
            }
            let if_false = self.conditional()?;
            if truthy(condition) { if_true } else { if_false }
        } else {
            condition
        };
        self.depth = self.depth.saturating_sub(1);
        Ok(value)
    }

    fn or(&mut self) -> Result<f64, LayoutError> {
        let mut value = self.and()?;
        while self.takes("||") {
            let right = self.and()?;
            if !truthy(value) {
                value = right;
            }
        }
        Ok(value)
    }

    fn and(&mut self) -> Result<f64, LayoutError> {
        let mut value = self.equality()?;
        while self.takes("&&") {
            let right = self.equality()?;
            if truthy(value) {
                value = right;
            }
        }
        Ok(value)
    }

    #[expect(
        clippy::float_cmp,
        reason = "JavaScript's equality of numbers is exact"
    )]
    fn equality(&mut self) -> Result<f64, LayoutError> {
        let mut value = self.comparison()?;
        while let Some(symbol) = self.takes_any(&["==", "!=", "===", "!=="]) {
            let right = self.comparison()?;
            value = truth(match symbol {
                "==" | "===" => value == right,
                _ => value != right,
            });
        }
        Ok(value)
    }

    fn comparison(&mut self) -> Result<f64, LayoutError> {
        let mut value = self.sum()?;
        while let Some(symbol) = self.takes_any(&["<", ">", "<=", ">="]) {
            let right = self.sum()?;
            value = truth(match symbol {
                "<" => value < right,
                ">" => value > right,
                "<=" => value <= right,
                _ => value >= right,
            });
        }
        Ok(value)
    }

    fn sum(&mut self) -> Result<f64, LayoutError> {
        let mut value = self.product()?;
        while let Some(symbol) = self.takes_any(&["+", "-"]) {
            let right = self.product()?;
            value = if symbol == "+" {
                value + right
            } else {
                value - right
            };
        }
        Ok(value)
    }

    #[expect(
        clippy::modulo_arithmetic,
        reason = "JavaScript's % on numbers is Rust's on floats, the sign of the left"
    )]
    fn product(&mut self) -> Result<f64, LayoutError> {
        let mut value = self.unary()?;
        while let Some(symbol) = self.takes_any(&["*", "/", "%"]) {
            let right = self.unary()?;
            value = match symbol {
                "*" => value * right,
                "/" => value / right,
                _ => value % right,
            };
        }
        Ok(value)
    }

    fn unary(&mut self) -> Result<f64, LayoutError> {
        let Some(symbol) = self.takes_any(&["-", "+", "!"]) else {
            return self.primary();
        };
        self.deeper()?;
        let operand = self.unary()?;
        self.depth = self.depth.saturating_sub(1);
        Ok(match symbol {
            "-" => -operand,
            "+" => operand,
            _ => truth(!truthy(operand)),
        })
    }

    fn primary(&mut self) -> Result<f64, LayoutError> {
        let token = self
            .tokens
            .get(self.at)
            .copied()
            .ok_or(LayoutError::Malformed)?;
        self.at = self.at.saturating_add(1);
        match token {
            Token::Number(value) => Ok(value),
            Token::Name("true") => Ok(1.0),
            Token::Name("false") => Ok(0.0),
            Token::Name(name) => self.names.value(name).ok_or(LayoutError::Undefined),
            Token::Symbol("(") => {
                let value = self.conditional()?;
                if self.takes(")") {
                    Ok(value)
                } else {
                    Err(LayoutError::Malformed)
                }
            }
            Token::Symbol(_) => Err(LayoutError::Malformed),
        }
    }
}

/// work out `text` with every name 1, for the fuzz target
#[cfg(fuzzing)]
pub(crate) fn evaluate_any(text: &str) -> Result<f64, LayoutError> {
    struct Ones;
    impl Names for Ones {
        fn value(&self, _: &str) -> Option<f64> {
            Some(1.0)
        }
    }
    evaluate(text, &Ones)
}
