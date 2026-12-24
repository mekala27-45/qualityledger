//! Minimal JSON value, parser, and serializer.
//!
//! Objects keep insertion order so reports read in the order fields were
//! added. Numbers are held as f64, which covers the counts, rates, and
//! thresholds this project stores.

use std::fmt::Write as _;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Number(f64),
    Text(String),
    Array(Vec<Value>),
    Object(Vec<(String, Value)>),
}

impl Value {
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Object(fields) => fields.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Text(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Number(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_object(&self) -> Option<&[(String, Value)]> {
        match self {
            Value::Object(fields) => Some(fields),
            _ => None,
        }
    }

    /// Short plain text form used when a JSON cell lands in a table.
    pub fn cell_text(&self) -> String {
        match self {
            Value::Null => String::new(),
            Value::Bool(b) => b.to_string(),
            // A display rounding step here could turn a negative amount into zero.
            Value::Number(n) => n.to_string(),
            Value::Text(s) => s.clone(),
            Value::Array(_) | Value::Object(_) => self.to_compact(),
        }
    }

    pub fn to_compact(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, 0, false);
        out
    }

    pub fn to_pretty(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, 0, true);
        out.push('\n');
        out
    }

    fn write(&self, out: &mut String, depth: usize, pretty: bool) {
        match self {
            Value::Null => out.push_str("null"),
            Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Value::Number(n) => out.push_str(&format_number(*n)),
            Value::Text(s) => write_escaped(out, s),
            Value::Array(items) => {
                if items.is_empty() {
                    out.push_str("[]");
                    return;
                }
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    if pretty {
                        out.push('\n');
                        indent(out, depth + 1);
                    }
                    item.write(out, depth + 1, pretty);
                }
                if pretty {
                    out.push('\n');
                    indent(out, depth);
                }
                out.push(']');
            }
            Value::Object(fields) => {
                if fields.is_empty() {
                    out.push_str("{}");
                    return;
                }
                out.push('{');
                for (i, (key, value)) in fields.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    if pretty {
                        out.push('\n');
                        indent(out, depth + 1);
                    }
                    write_escaped(out, key);
                    out.push(':');
                    if pretty {
                        out.push(' ');
                    }
                    value.write(out, depth + 1, pretty);
                }
                if pretty {
                    out.push('\n');
                    indent(out, depth);
                }
                out.push('}');
            }
        }
    }
}

fn indent(out: &mut String, depth: usize) {
    for _ in 0..depth {
        out.push_str("  ");
    }
}

pub fn format_number(n: f64) -> String {
    if n != 0.0 && n.abs() < 1e-6 {
        // Avoid a long run of leading zeroes for tiny measurements.
        format!("{n:e}")
    } else if n == n.trunc() && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else if n == n.trunc() {
        // Keep the exact decimal digits of large integral counts.
        format!("{n:.0}")
    } else {
        // Rounding a metric here can put it across its rule's threshold.
        n.to_string()
    }
}

fn write_escaped(out: &mut String, text: &str) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

pub fn parse(text: &str) -> Result<Value, String> {
    parse_document(text, Context::Json, None)
}

/// Only direct fields of a JSON Lines row become table cells. Nested
/// objects and arrays still use the normal JSON representation.
pub(crate) fn parse_row(text: &str) -> Result<Value, String> {
    parse_document(text, Context::Row, None)
}

#[derive(Clone, Copy)]
enum Context {
    Json,
    Row,
    Cell,
}

// Only the contract reader needs to check integer bounds against their
// original spelling. Keep the general JSON reader and row format unchanged.
pub(crate) fn parse_contract(text: &str, problems: &mut Vec<String>) -> Result<Value, String> {
    parse_document(text, Context::Json, Some(problems))
}

fn parse_document(
    text: &str,
    context: Context,
    contract_problems: Option<&mut Vec<String>>,
) -> Result<Value, String> {
    let bytes: Vec<char> = text.chars().collect();
    let mut parser = Parser { chars: &bytes, pos: 0, contract_problems };
    parser.skip_ws();
    let value = parser.value(context)?;
    parser.skip_ws();
    if parser.pos != bytes.len() {
        return Err(format!("trailing characters at offset {}", parser.pos));
    }
    Ok(value)
}

struct Parser<'a> {
    chars: &'a [char],
    pos: usize,
    contract_problems: Option<&'a mut Vec<String>>,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek();
        if ch.is_some() {
            self.pos += 1;
        }
        ch
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t' | '\n' | '\r')) {
            self.pos += 1;
        }
    }

    fn expect(&mut self, want: char) -> Result<(), String> {
        if self.bump() == Some(want) {
            Ok(())
        } else {
            Err(format!("expected {} at offset {}", want, self.pos))
        }
    }

    fn value(&mut self, context: Context) -> Result<Value, String> {
        match self.peek() {
            Some('{') => self.object(match context {
                Context::Row => Context::Cell,
                _ => Context::Json,
            }),
            Some('[') => self.array(),
            Some('"') => Ok(Value::Text(self.string()?)),
            Some('t') => self.keyword("true", Value::Bool(true)),
            Some('f') => self.keyword("false", Value::Bool(false)),
            Some('n') => self.keyword("null", Value::Null),
            Some(c) if c == '-' || c.is_ascii_digit() => self.number(context),
            other => Err(format!("unexpected {:?} at offset {}", other, self.pos)),
        }
    }

    fn keyword(&mut self, word: &str, value: Value) -> Result<Value, String> {
        for want in word.chars() {
            if self.bump() != Some(want) {
                return Err(format!("invalid keyword at offset {}", self.pos));
            }
        }
        Ok(value)
    }

    fn digits(&mut self) -> Result<(), String> {
        let start = self.pos;
        while matches!(self.peek(), Some('0'..='9')) {
            self.pos += 1;
        }
        if self.pos == start {
            return Err(format!("expected digit at offset {}", start));
        }
        Ok(())
    }

    fn number(&mut self, context: Context) -> Result<Value, String> {
        let start = self.pos;
        if self.peek() == Some('-') {
            self.pos += 1;
        }
        if self.peek() == Some('0') {
            self.pos += 1;
            if matches!(self.peek(), Some('0'..='9')) {
                return Err(format!("leading zero at offset {}", start));
            }
        } else {
            self.digits()?;
        }
        let integer_end = self.pos;
        if self.peek() == Some('.') {
            self.pos += 1;
            self.digits()?;
        }
        if matches!(self.peek(), Some('e' | 'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some('+' | '-')) {
                self.pos += 1;
            }
            self.digits()?;
        }
        let text: String = self.chars[start..self.pos].iter().collect();
        match text.parse::<f64>() {
            // Keep the same syntax and finite-number checks for all inputs.
            // A rounded f64 cannot distinguish adjacent large integer keys.
            Ok(n) if n.is_finite() && self.pos == integer_end && matches!(context, Context::Cell) => {
                Ok(Value::Text(text))
            }
            Ok(n) if n.is_finite() => Ok(Value::Number(n)),
            _ => Err(format!("invalid number at offset {}", start)),
        }
    }

    fn string(&mut self) -> Result<String, String> {
        self.expect('"')?;
        let mut out = String::new();
        loop {
            match self.bump() {
                None => return Err("unterminated string".to_string()),
                Some('"') => return Ok(out),
                Some('\\') => match self.bump() {
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('/') => out.push('/'),
                    Some('b') => out.push('\u{0008}'),
                    Some('f') => out.push('\u{000c}'),
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some('u') => {
                        let hi = self.hex4()?;
                        if (0xd800..0xdc00).contains(&hi) {
                            // Surrogate pair.
                            if self.bump() == Some('\\') && self.bump() == Some('u') {
                                let lo = self.hex4()?;
                                if !(0xdc00..0xe000).contains(&lo) {
                                    return Err("expected low surrogate".to_string());
                                }
                                let cp = 0x10000 + ((hi - 0xd800) << 10) + (lo - 0xdc00);
                                out.push(char::from_u32(cp).ok_or("invalid surrogate pair")?);
                            } else {
                                return Err("lone surrogate in string".to_string());
                            }
                        } else {
                            out.push(char::from_u32(hi).ok_or("lone low surrogate")?);
                        }
                    }
                    other => return Err(format!("invalid escape {:?}", other)),
                },
                Some(c) if c < ' ' => return Err("unescaped control character".to_string()),
                Some(c) => out.push(c),
            }
        }
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let mut value = 0u32;
        for _ in 0..4 {
            let ch = self.bump().ok_or("short unicode escape")?;
            let digit = ch.to_digit(16).ok_or("bad unicode escape")?;
            value = value * 16 + digit;
        }
        Ok(value)
    }

    fn array(&mut self) -> Result<Value, String> {
        self.expect('[')?;
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(']') {
            self.pos += 1;
            return Ok(Value::Array(items));
        }
        loop {
            self.skip_ws();
            items.push(self.value(Context::Json)?);
            self.skip_ws();
            match self.bump() {
                Some(',') => continue,
                Some(']') => return Ok(Value::Array(items)),
                other => return Err(format!("expected , or ] got {:?}", other)),
            }
        }
    }

    fn object(&mut self, fields_context: Context) -> Result<Value, String> {
        self.expect('{')?;
        let mut fields = Vec::new();
        let mut rounded = Vec::new();
        let mut keys = std::collections::HashSet::new();
        self.skip_ws();
        if self.peek() == Some('}') {
            self.pos += 1;
            return Ok(Value::Object(fields));
        }
        loop {
            self.skip_ws();
            let key = self.string()?;
            if !keys.insert(key.clone()) {
                return Err(format!("duplicate object key at offset {}", self.pos));
            }
            self.skip_ws();
            self.expect(':')?;
            self.skip_ws();
            let start = self.pos;
            let value = self.value(fields_context)?;
            if self.contract_problems.is_some() && matches!(key.as_str(), "min" | "max") {
                if let Some(n) = value.as_f64() {
                    let token: String = self.chars[start..self.pos].iter().collect();
                    if !token.contains(['.', 'e', 'E']) && token != format!("{n:.0}") {
                        rounded.push(key.clone());
                    }
                }
            }
            fields.push((key, value));
            self.skip_ws();
            match self.bump() {
                Some(',') => continue,
                Some('}') => break,
                other => return Err(format!("expected , or }} got {:?}", other)),
            }
        }
        let object = Value::Object(fields);
        // The column type can occur after the bounds in a JSON object.
        if !rounded.is_empty() && object.get("type").and_then(Value::as_str) == Some("integer") {
            if let Some(problems) = self.contract_problems.as_mut() {
                let name = object.get("name").and_then(Value::as_str).unwrap_or("?");
                for key in rounded {
                    problems.push(format!("column {name} {key} cannot be represented exactly"));
                }
            }
        }
        Ok(object)
    }
}

/// Escape text for HTML report output.
pub fn html_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_nested() {
        let text = r#"{"a":[1,2.5,"x\n",true,null],"b":{"c":"d"}}"#;
        let value = parse(text).unwrap();
        assert_eq!(value.to_compact(), text);
        assert_eq!(parse(&value.to_pretty()).unwrap(), value);
    }

    #[test]
    fn tiny_nonzero_numbers_survive_both_json_formats() {
        for magnitude in [f64::from_bits(1), 1e-200, 4.9e-7, 9.999999e-7, 1e-6] {
            for n in [magnitude, -magnitude] {
                let number = Value::Number(n);
                assert_eq!(parse(&number.to_compact()).unwrap(), number);
                assert_eq!(parse(&number.to_pretty()).unwrap(), number);
            }
        }
        assert_eq!(format_number(0.0), "0");
        assert_eq!(format_number(-0.0), "0");
        assert_eq!(format_number(1e-6), "0.000001");
        assert_eq!(format_number(1.25), "1.25");
    }

    #[test]
    fn fractional_metrics_round_trip_without_crossing_thresholds() {
        for n in [1.0 / 3.0, 2.0 / 3.0, 0.10000001, 1.0 - f64::EPSILON, f64::MAX] {
            for value in [Value::Number(n), Value::Number(-n)] {
                assert_eq!(parse(&value.to_compact()).unwrap(), value);
                assert_eq!(parse(&value.to_pretty()).unwrap(), value);
            }
        }
        assert_eq!(format_number(9_223_372_036_854_775_808.0), "9223372036854775808");
    }

    #[test]
    fn rejects_trailing() {
        assert!(parse("{} extra").is_err());
        assert!(parse("[1,]").is_err());
    }

    #[test]
    fn unicode_escape() {
        assert_eq!(parse(r#""A""#).unwrap(), Value::Text("A".into()));
        assert_eq!(parse(r#""\ud83d\ude80""#).unwrap(), Value::Text("\u{1f680}".into()));
        for bad in [
            r#""\ud800\u0041""#,
            r#""\ud800\ud800""#,
            r#""\ud800\ue000""#,
            r#""\ud800""#,
            r#""\udc00""#,
            "\"line\nbreak\"",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn json_numbers_follow_the_decimal_grammar() {
        for bad in ["01", "-02", "-.1", "1.", "1.e2", "+3", "-", "2e", "3e+", "1e999"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        for valid in ["0", "-0", "-0.3", "1.02", "1e-7", "10E+2"] {
            assert!(parse(valid).is_ok(), "{valid}");
        }
    }
}
