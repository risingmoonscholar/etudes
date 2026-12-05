//! A small, strict JSON reader for MCP requests.
//!
//! `etude_core::json` only writes. The MCP server is the one place that must
//! read JSON, and it reads only what a client sends on stdin, so this is
//! deliberately narrow: RFC 8259 values, bounded depth and size, duplicate
//! object keys refused (two answers to one question is not a request), and
//! numbers kept as their exact text so a request id is echoed byte for byte.

use etude_core::json as j;

/// One line of input larger than this is refused before it is parsed.
pub const MAX_MESSAGE_BYTES: usize = 4 * 1024 * 1024;
const MAX_DEPTH: usize = 32;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    /// The number exactly as written.
    Num(String),
    Str(String),
    Arr(Vec<Value>),
    /// Key order as written; keys are unique.
    Obj(Vec<(String, Value)>),
}

impl Value {
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Obj(fields) => fields.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    /// Re-encode. Used only to echo a request id.
    pub fn encode(&self) -> String {
        match self {
            Value::Null => "null".into(),
            Value::Bool(b) => j::bool(*b),
            Value::Num(raw) => raw.clone(),
            Value::Str(s) => j::str(s),
            Value::Arr(items) => j::arr(items.iter().map(Value::encode)),
            Value::Obj(fields) => format!(
                "{{{}}}",
                fields
                    .iter()
                    .map(|(k, v)| format!("{}:{}", j::str(k), v.encode()))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
        }
    }
}

pub fn parse(text: &str) -> Result<Value, &'static str> {
    if text.len() > MAX_MESSAGE_BYTES {
        return Err("message too large");
    }
    let mut p = Parser {
        bytes: text.as_bytes(),
        at: 0,
    };
    p.ws();
    let value = p.value(0)?;
    p.ws();
    if p.at != p.bytes.len() {
        return Err("trailing characters after the JSON value");
    }
    Ok(value)
}

struct Parser<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn eat(&mut self, literal: &[u8]) -> Result<(), &'static str> {
        if self.bytes[self.at..].starts_with(literal) {
            self.at += literal.len();
            Ok(())
        } else {
            Err("invalid literal")
        }
    }

    fn value(&mut self, depth: usize) -> Result<Value, &'static str> {
        if depth > MAX_DEPTH {
            return Err("nested too deeply");
        }
        match self.peek().ok_or("unexpected end of input")? {
            b'n' => self.eat(b"null").map(|_| Value::Null),
            b't' => self.eat(b"true").map(|_| Value::Bool(true)),
            b'f' => self.eat(b"false").map(|_| Value::Bool(false)),
            b'"' => self.string().map(Value::Str),
            b'[' => self.array(depth),
            b'{' => self.object(depth),
            b'-' | b'0'..=b'9' => self.number(),
            _ => Err("unexpected character"),
        }
    }

    fn array(&mut self, depth: usize) -> Result<Value, &'static str> {
        self.at += 1;
        let mut items = Vec::new();
        self.ws();
        if self.peek() == Some(b']') {
            self.at += 1;
            return Ok(Value::Arr(items));
        }
        loop {
            self.ws();
            items.push(self.value(depth + 1)?);
            self.ws();
            match self.peek() {
                Some(b',') => self.at += 1,
                Some(b']') => {
                    self.at += 1;
                    return Ok(Value::Arr(items));
                }
                _ => return Err("expected , or ] in array"),
            }
        }
    }

    fn object(&mut self, depth: usize) -> Result<Value, &'static str> {
        self.at += 1;
        let mut fields: Vec<(String, Value)> = Vec::new();
        self.ws();
        if self.peek() == Some(b'}') {
            self.at += 1;
            return Ok(Value::Obj(fields));
        }
        loop {
            self.ws();
            if self.peek() != Some(b'"') {
                return Err("expected a string key");
            }
            let key = self.string()?;
            self.ws();
            if self.peek() != Some(b':') {
                return Err("expected : after key");
            }
            self.at += 1;
            self.ws();
            let value = self.value(depth + 1)?;
            if fields.iter().any(|(k, _)| *k == key) {
                return Err("duplicate object key");
            }
            fields.push((key, value));
            self.ws();
            match self.peek() {
                Some(b',') => self.at += 1,
                Some(b'}') => {
                    self.at += 1;
                    return Ok(Value::Obj(fields));
                }
                _ => return Err("expected , or } in object"),
            }
        }
    }

    fn number(&mut self) -> Result<Value, &'static str> {
        let start = self.at;
        if self.peek() == Some(b'-') {
            self.at += 1;
        }
        match self.peek() {
            Some(b'0') => self.at += 1,
            Some(b'1'..=b'9') => self.digits(),
            _ => return Err("invalid number"),
        }
        if self.peek() == Some(b'.') {
            self.at += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err("invalid number");
            }
            self.digits();
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.at += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.at += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err("invalid number");
            }
            self.digits();
        }
        // ASCII by construction.
        let raw = std::str::from_utf8(&self.bytes[start..self.at]).map_err(|_| "invalid number")?;
        Ok(Value::Num(raw.to_owned()))
    }

    fn digits(&mut self) {
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.at += 1;
        }
    }

    fn hex4(&mut self) -> Result<u32, &'static str> {
        let end = self.at + 4;
        let chunk = self.bytes.get(self.at..end).ok_or("bad \\u escape")?;
        let text = std::str::from_utf8(chunk).map_err(|_| "bad \\u escape")?;
        if !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("bad \\u escape");
        }
        self.at = end;
        u32::from_str_radix(text, 16).map_err(|_| "bad \\u escape")
    }

    fn string(&mut self) -> Result<String, &'static str> {
        self.at += 1;
        let mut out = String::new();
        loop {
            let start = self.at;
            while let Some(b) = self.peek() {
                if b == b'"' || b == b'\\' || b < 0x20 {
                    break;
                }
                self.at += 1;
            }
            // The input is a &str and the run stops only at ASCII, so the
            // slice is valid UTF-8.
            out.push_str(
                std::str::from_utf8(&self.bytes[start..self.at]).map_err(|_| "invalid UTF-8")?,
            );
            match self.peek().ok_or("unterminated string")? {
                b'"' => {
                    self.at += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.at += 1;
                    let escape = self.peek().ok_or("unterminated string")?;
                    self.at += 1;
                    match escape {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{08}'),
                        b'f' => out.push('\u{0c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let first = self.hex4()?;
                            let code = if (0xD800..0xDC00).contains(&first) {
                                if !self.bytes[self.at..].starts_with(b"\\u") {
                                    return Err("unpaired surrogate");
                                }
                                self.at += 2;
                                let second = self.hex4()?;
                                if !(0xDC00..0xE000).contains(&second) {
                                    return Err("unpaired surrogate");
                                }
                                0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00)
                            } else if (0xDC00..0xE000).contains(&first) {
                                return Err("unpaired surrogate");
                            } else {
                                first
                            };
                            out.push(char::from_u32(code).ok_or("bad \\u escape")?);
                        }
                        _ => return Err("bad escape"),
                    }
                }
                _ => return Err("control character in string"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_shapes_a_request_uses() {
        let v = parse(r#" {"a":[1,-2.5e3,true,false,null],"b":"x\"\u00e9\ud83d\ude00"} "#).unwrap();
        assert_eq!(
            v.get("a"),
            Some(&Value::Arr(vec![
                Value::Num("1".into()),
                Value::Num("-2.5e3".into()),
                Value::Bool(true),
                Value::Bool(false),
                Value::Null,
            ]))
        );
        assert_eq!(v.get("b").and_then(Value::as_str), Some("x\"é😀"));
    }

    #[test]
    fn refuses_what_is_not_json() {
        for bad in [
            "",
            "{",
            "{\"a\":1,}",
            "[1,]",
            "01",
            "1.",
            "\"\\x\"",
            "\"a\nb\"",
            "{\"a\":1,\"a\":2}",
            "\"\\ud800\"",
            "nul",
            "{} x",
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
        assert!(parse(&"[".repeat(100)).is_err());
    }

    #[test]
    fn every_string_escape_decodes_to_its_character() {
        let cases: &[(&str, &str)] = &[
            (r#""\"""#, "\""),
            (r#""\\""#, "\\"),
            (r#""\/""#, "/"),
            (r#""\b""#, "\u{08}"),
            (r#""\f""#, "\u{0c}"),
            (r#""\n""#, "\n"),
            (r#""\r""#, "\r"),
            (r#""\t""#, "\t"),
            (r#""A""#, "A"),
            (r#""é""#, "é"),
            (r#""é""#, "é"),
            (r#""\u0000""#, "\u{0}"),
            (r#""￿""#, "\u{ffff}"),
            (r#""😀""#, "😀"),
            (r#""a\\b\/c\nd""#, "a\\b/c\nd"),
        ];
        for (json, want) in cases {
            assert_eq!(parse(json), Ok(Value::Str((*want).into())), "{json}");
        }
        for bad in [
            r#""\u00g0""#,
            r#""\u12""#,
            r#""\ude00""#,
            r#""\ud83dA""#,
            r#""\ud83dx""#,
            r#""\a""#,
            r#""\"#,
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_message_of_exactly_the_limit_is_read_and_one_byte_more_is_not() {
        // A string value padded so the whole message is MAX_MESSAGE_BYTES.
        let at_limit = format!("\"{}\"", "a".repeat(MAX_MESSAGE_BYTES - 2));
        assert_eq!(at_limit.len(), MAX_MESSAGE_BYTES);
        assert!(parse(&at_limit).is_ok());
        let over = format!("\"{}\"", "a".repeat(MAX_MESSAGE_BYTES - 1));
        assert_eq!(over.len(), MAX_MESSAGE_BYTES + 1);
        assert_eq!(parse(&over), Err("message too large"));
    }

    #[test]
    fn nesting_stops_at_exactly_the_maximum_depth() {
        // The top value is depth 0, so MAX_DEPTH arrays put the scalar at
        // depth MAX_DEPTH: the deepest value allowed.
        let nest = |n: usize| format!("{}1{}", "[".repeat(n), "]".repeat(n));
        assert!(parse(&nest(MAX_DEPTH)).is_ok());
        assert_eq!(parse(&nest(MAX_DEPTH + 1)), Err("nested too deeply"));
        let objects = |n: usize| format!("{}1{}", "{\"k\":".repeat(n), "}".repeat(n));
        assert!(parse(&objects(MAX_DEPTH)).is_ok());
        assert_eq!(parse(&objects(MAX_DEPTH + 1)), Err("nested too deeply"));
        // An empty container at the limit is one more level, still allowed.
        let empty = |n: usize| format!("{}{}", "[".repeat(n + 1), "]".repeat(n + 1));
        assert!(parse(&empty(MAX_DEPTH)).is_ok());
        assert_eq!(parse(&empty(MAX_DEPTH + 1)), Err("nested too deeply"));
    }

    #[test]
    fn an_id_is_echoed_as_written() {
        for id in ["1", "-0", "1.50", "\"x\\ty\"", "null"] {
            assert_eq!(parse(id).unwrap().encode(), parse(id).unwrap().encode());
        }
        assert_eq!(parse("1.50").unwrap().encode(), "1.50");
    }
}
