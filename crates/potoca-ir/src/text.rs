//! Text form of values, shared by counterexamples, the replay harness and
//! contract messages. [`parse`] reads back what `Value`'s `Display` writes.

use std::collections::BTreeMap;

use crate::{Type, Value};

/// Quote a string. Only printable ASCII appears unescaped, so the text is
/// unambiguous in terminals, in Go and in TLA+ files alike.
pub fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            ' '..='~' => out.push(c),
            _ => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
        }
    }
    out.push('"');
    out
}

/// Parse the text of a value of type `ty`. `None` when it is malformed.
///
/// Errors read as `nil` or as an opaque error: contracts can only compare
/// them with `nil`.
pub fn parse(text: &str, ty: &Type) -> Option<Value> {
    if matches!(ty, Type::Error) {
        return match text {
            "nil" => Some(Value::Error(None)),
            "" => None,
            other => Some(Value::Error(Some(other.to_string()))),
        };
    }
    let mut p = Reader { rest: text };
    let v = p.value(ty)?;
    p.rest.is_empty().then_some(v)
}

struct Reader<'a> {
    rest: &'a str,
}

impl Reader<'_> {
    fn eat(&mut self, s: &str) -> Option<()> {
        self.rest = self.rest.strip_prefix(s)?;
        Some(())
    }

    fn word(&mut self) -> &str {
        let end = self
            .rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
            .unwrap_or(self.rest.len());
        let (w, rest) = self.rest.split_at(end);
        self.rest = rest;
        w
    }

    fn string(&mut self) -> Option<String> {
        self.eat("\"")?;
        let mut out = String::new();
        loop {
            let c = self.rest.chars().next()?;
            self.rest = &self.rest[c.len_utf8()..];
            match c {
                '"' => return Some(out),
                '\\' => {
                    if self.eat("u{").is_some() {
                        let (hex, rest) = self.rest.split_once('}')?;
                        self.rest = rest;
                        out.push(char::from_u32(u32::from_str_radix(hex, 16).ok()?)?);
                    } else {
                        let c = self.rest.chars().next()?;
                        self.rest = &self.rest[c.len_utf8()..];
                        out.push(c);
                    }
                }
                c => out.push(c),
            }
        }
    }

    fn value(&mut self, ty: &Type) -> Option<Value> {
        match ty {
            Type::Int { .. } => self.word().parse().ok().map(Value::Int),
            Type::Bool => self.word().parse().ok().map(Value::Bool),
            Type::String { .. } => self.string().map(Value::String),
            Type::Error => None,
            Type::Array { len, elem } => {
                self.eat("[")?;
                let mut items = Vec::new();
                for i in 0..*len {
                    if i > 0 {
                        self.eat(", ")?;
                    }
                    items.push(self.value(elem)?);
                }
                self.eat("]")?;
                Some(Value::Array(items))
            }
            Type::Slice { elem } => {
                if self.eat("nil").is_some() {
                    return Some(Value::List(None));
                }
                self.eat("[")?;
                let mut items = Vec::new();
                while self.eat("]").is_none() {
                    if !items.is_empty() {
                        self.eat(", ")?;
                    }
                    items.push(self.value(elem)?);
                }
                Some(Value::List(Some(items)))
            }
            Type::Struct { fields, .. } => {
                self.eat("{")?;
                let mut out = BTreeMap::new();
                // `Display` writes fields in name order.
                let mut sorted: Vec<_> = fields.iter().collect();
                sorted.sort_by(|a, b| a.name.cmp(&b.name));
                for (i, f) in sorted.iter().enumerate() {
                    if i > 0 {
                        self.eat(", ")?;
                    }
                    self.eat(&f.name)?;
                    self.eat(": ")?;
                    out.insert(f.name.clone(), self.value(&f.ty)?);
                }
                self.eat("}")?;
                Some(Value::Struct(out))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StructField;
    use proptest::prelude::*;

    fn string() -> Type {
        Type::String { name: None }
    }

    proptest! {
        #[test]
        fn quoted_strings_round_trip(s in any::<String>()) {
            let q = quote(&s);
            prop_assert!(q.bytes().all(|b| (b' '..=b'~').contains(&b)));
            prop_assert_eq!(parse(&q, &string()), Some(Value::String(s)));
        }
    }

    #[test]
    fn nested_values_round_trip() {
        let ty = Type::Array {
            len: 2,
            elem: Box::new(Type::Struct {
                name: "T".into(),
                fields: vec![
                    StructField {
                        name: "name".into(),
                        ty: string(),
                    },
                    StructField {
                        name: "OK".into(),
                        ty: Type::Bool,
                    },
                ],
            }),
        };
        let item = |s: &str| {
            Value::Struct(BTreeMap::from([
                ("name".to_string(), Value::String(s.into())),
                ("OK".to_string(), Value::Bool(true)),
            ]))
        };
        let v = Value::Array(vec![item("a, b}"), item("\"\\é")]);
        assert_eq!(parse(&v.to_string(), &ty), Some(v));
        assert_eq!(parse("[1]", &ty), None);
    }

    #[test]
    fn nil_and_empty_slices_are_different() {
        let ty = Type::Slice {
            elem: Box::new(string()),
        };
        for v in [
            Value::List(None),
            Value::List(Some(vec![])),
            Value::List(Some(vec![
                Value::String("a".into()),
                Value::String("]".into()),
            ])),
        ] {
            assert_eq!(parse(&v.to_string(), &ty), Some(v));
        }
        assert_eq!(parse("[\"a\"", &ty), None);
    }
}
