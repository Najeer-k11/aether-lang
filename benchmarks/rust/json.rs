// Writes a JSON text, parses it into a tree, and writes the tree again.
use std::fmt::Write;

enum Value {
    Null,
    Truth(bool),
    Number(f64),
    Text(String),
    List(Vec<Value>),
    Object(Vec<(String, Value)>),
}

struct Bad(usize); // where the text isn't JSON

struct Parser<'a> { text: &'a str, at: usize }

impl Parser<'_> {
    fn peek(&self) -> u8 { self.text.as_bytes().get(self.at).copied().unwrap_or(0) }

    fn spaces(&mut self) {
        while matches!(self.peek(), b' ' | b'\n' | b'\t' | b'\r') { self.at += 1; }
    }

    fn expect(&mut self, b: u8) -> Result<(), Bad> {
        self.spaces();
        if self.peek() != b { return Err(Bad(self.at)); }
        self.at += 1;
        Ok(())
    }

    fn word(&mut self, w: &str) -> Result<(), Bad> {
        if !self.text[self.at..].starts_with(w) { return Err(Bad(self.at)); }
        self.at += w.len();
        Ok(())
    }

    fn value(&mut self) -> Result<Value, Bad> {
        self.spaces();
        Ok(match self.peek() {
            b'{' => {
                self.at += 1;
                let mut members = Vec::new();
                self.spaces();
                if self.peek() == b'}' {
                    self.at += 1;
                    return Ok(Value::Object(members));
                }
                loop {
                    self.spaces();
                    let name = self.string()?;
                    self.expect(b':')?;
                    members.push((name, self.value()?));
                    self.spaces();
                    if self.peek() != b',' { break; }
                    self.at += 1;
                }
                self.expect(b'}')?;
                Value::Object(members)
            }
            b'[' => {
                self.at += 1;
                let mut items = Vec::new();
                self.spaces();
                if self.peek() == b']' {
                    self.at += 1;
                    return Ok(Value::List(items));
                }
                loop {
                    items.push(self.value()?);
                    self.spaces();
                    if self.peek() != b',' { break; }
                    self.at += 1;
                }
                self.expect(b']')?;
                Value::List(items)
            }
            b'"' => Value::Text(self.string()?),
            b't' => { self.word("true")?; Value::Truth(true) }
            b'f' => { self.word("false")?; Value::Truth(false) }
            b'n' => { self.word("null")?; Value::Null }
            _ => {
                let start = self.at;
                while matches!(self.peek(), b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E') { self.at += 1; }
                Value::Number(self.text[start..self.at].parse().map_err(|_| Bad(start))?)
            }
        })
    }

    fn string(&mut self) -> Result<String, Bad> {
        if self.peek() != b'"' { return Err(Bad(self.at)); }
        self.at += 1;
        let mut to = String::new();
        let mut start = self.at;
        loop {
            let b = self.peek();
            if self.at >= self.text.len() { return Err(Bad(self.at)); }
            if b == b'"' { break; }
            if b == b'\\' {
                to.push_str(&self.text[start..self.at]);
                self.at += 1;
                to.push(match self.peek() {
                    b'n' => '\n',
                    b't' => '\t',
                    b'"' => '"',
                    b'\\' => '\\',
                    _ => return Err(Bad(self.at)),
                });
                self.at += 1;
                start = self.at;
            } else { self.at += 1; }
        }
        to.push_str(&self.text[start..self.at]);
        self.at += 1;
        Ok(to)
    }
}

fn write_text(to: &mut String, text: &str) {
    to.push('"');
    for c in text.chars() {
        match c {
            '\n' => to.push_str("\\n"),
            '\t' => to.push_str("\\t"),
            '"' => to.push_str("\\\""),
            '\\' => to.push_str("\\\\"),
            _ => to.push(c),
        }
    }
    to.push('"');
}

fn write(to: &mut String, v: &Value) {
    match v {
        Value::Null => to.push_str("null"),
        Value::Truth(b) => to.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => write!(to, "{n:.3}").unwrap(),
        Value::Text(s) => write_text(to, s),
        Value::List(items) => {
            to.push('[');
            for (i, x) in items.iter().enumerate() {
                if i > 0 { to.push(','); }
                write(to, x);
            }
            to.push(']');
        }
        Value::Object(members) => {
            to.push('{');
            for (i, (name, value)) in members.iter().enumerate() {
                if i > 0 { to.push(','); }
                write_text(to, name);
                to.push(':');
                write(to, value);
            }
            to.push('}');
        }
    }
}

fn sum(v: &Value) -> f64 {
    match v {
        Value::Number(n) => *n,
        Value::List(items) => items.iter().fold(0.0, |t, x| t + sum(x)),
        Value::Object(members) => members.iter().fold(0.0, |t, m| t + sum(&m.1)),
        _ => 0.0,
    }
}

fn main() {
    let mut text = String::new();
    let mut x: i64 = 42;
    text.push('[');
    for i in 0..20_000 {
        x = (x * 1103515245 + 12345) % 2147483648;
        if i > 0 { text.push_str(",\n"); }
        write!(text, "{{\"id\": {i}, \"name\": \"user {}\", \"score\": {}.{}, \"tags\": [\"a\\tb\", \"say \\\"hi\\\"\", \"äöü\"], ", x % 1000, x % 100000, x / 7 % 10).unwrap();
        write!(text, "\"active\": {}, \"parent\": null, \"place\": {{\"x\": {}, \"y\": -{}.5}}}}", x % 2 == 0, x % 360, x % 90).unwrap();
    }
    text.push(']');
    let mut total = 0.0;
    let mut length = 0;
    for _ in 0..12 {
        let mut p = Parser { text: &text, at: 0 };
        let v = match p.value() {
            Ok(v) => v,
            Err(Bad(at)) => return println!("not JSON at {at}"),
        };
        total += sum(&v);
        let mut again = String::new();
        write(&mut again, &v);
        length += again.len();
    }
    println!("{} {total:.1} {length}", text.len());
}
