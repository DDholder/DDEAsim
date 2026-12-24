use crate::Diagnostics;
use anyhow::Result;
use serde::de::{DeserializeSeed, Deserializer, Error, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};
use std::{fmt, fs::File, io::Read, path::Path};

pub fn read_json(source: impl AsRef<Path>) -> Result<Value> {
    let source = source.as_ref();
    if !source.is_file() {
        return Err(Diagnostics::one("input.file", "", "Expected a readable regular file").into());
    }
    let mut file =
        File::open(source).map_err(|_| Diagnostics::one("input.open", "", "Cannot open input"))?;
    let mut input = Vec::new();
    file.read_to_end(&mut input)
        .map_err(|_| Diagnostics::one("input.read", "", "Failed reading input"))?;
    parse_json(&input)
}

// nlohmann parses the integer token -0 as 0, while serde_json promotes it to
// -0.0. Replace only that sign with whitespace, retaining JSON source offsets.
fn integer_zero(bytes: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    let mut normalized = std::borrow::Cow::Borrowed(bytes);
    let mut quoted = false;
    let mut indices = bytes.iter().enumerate();
    while let Some((i, byte)) = indices.next() {
        match byte {
            b'\\' if quoted => {
                indices.next();
            }
            b'"' => quoted = !quoted,
            b'-' if !quoted
                && bytes.get(i + 1) == Some(&b'0')
                && (i == 0
                    || matches!(
                        bytes[i - 1],
                        b'[' | b',' | b':' | b' ' | b'\r' | b'\n' | b'\t'
                    ))
                && matches!(
                    bytes.get(i + 2),
                    None | Some(b',' | b']' | b'}' | b' ' | b'\r' | b'\n' | b'\t')
                ) =>
            {
                normalized.to_mut()[i] = b' ';
            }
            _ => {}
        }
    }
    normalized
}

/// Parse UTF-8 JSON, accepting an optional BOM but not duplicate keys or trailing data.
pub fn parse_json(bytes: &[u8]) -> Result<Value> {
    let bytes = integer_zero(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes));
    let mut de = serde_json::Deserializer::from_slice(&bytes);
    // The document contract counts depth from zero; enforce it in the seed below.
    de.disable_recursion_limit();
    JsonAt(0)
        .deserialize(&mut de)
        .and_then(|value| de.end().map(|()| value))
        .map_err(|err| Diagnostics::one("input.json", "", err.to_string()).into())
}

#[derive(Clone, Copy)]
struct JsonAt(u16);

impl<'de> DeserializeSeed<'de> for JsonAt {
    type Value = Value;
    fn deserialize<D: Deserializer<'de>>(self, de: D) -> Result<Value, D::Error> {
        if self.0 > 128 {
            return Err(D::Error::custom("JSON nesting exceeds 128"));
        }
        de.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for JsonAt {
    type Value = Value;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }
    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_bool<E>(self, v: bool) -> Result<Value, E> {
        Ok(v.into())
    }
    fn visit_i64<E>(self, v: i64) -> Result<Value, E> {
        Ok(v.into())
    }
    fn visit_u64<E>(self, v: u64) -> Result<Value, E> {
        Ok(v.into())
    }
    fn visit_f64<E>(self, v: f64) -> Result<Value, E> {
        Ok(v.into())
    }
    fn visit_str<E>(self, v: &str) -> Result<Value, E> {
        Ok(v.into())
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut access: A) -> Result<Value, A::Error> {
        let mut entries = Vec::new();
        while let Some(value) = access.next_element_seed(Self(self.0 + 1))? {
            entries.push(value);
        }
        Ok(Value::Array(entries))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Value, A::Error> {
        let mut entries = Map::new();
        while let Some(key) = access.next_key::<String>()? {
            if entries.contains_key(&key) {
                return Err(A::Error::custom(format!(
                    "Duplicate JSON key: {}",
                    Value::String(key)
                )));
            }
            entries.insert(key, access.next_value_seed(Self(self.0 + 1))?);
        }
        Ok(Value::Object(entries))
    }
}
