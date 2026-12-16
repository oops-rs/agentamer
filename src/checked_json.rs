//! Checked object decoding for private JSONL payloads and ACP envelopes.
use serde::Deserialize;
use serde_json::Value;
use std::fmt;

pub(crate) fn parse(bytes: &[u8]) -> Option<Value> {
    serde_json::from_slice::<Checked>(bytes)
        .ok()
        .map(|value| value.0)
}

// Reject duplicate object keys at every level, including escaped aliases.
// serde_json's default Value would silently keep the last session or error code.
struct Checked(Value);

impl<'de> Deserialize<'de> for Checked {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = Checked;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a unique-key JSON value")
            }
            fn visit_map<M: serde::de::MapAccess<'de>>(
                self,
                mut entries: M,
            ) -> Result<Checked, M::Error> {
                let mut map = serde_json::Map::new();
                while let Some(key) = entries.next_key::<String>()? {
                    if map.contains_key(&key) {
                        return Err(serde::de::Error::custom("duplicate key"));
                    }
                    map.insert(key, entries.next_value::<Checked>()?.0);
                }
                Ok(Checked(Value::Object(map)))
            }
            fn visit_seq<S: serde::de::SeqAccess<'de>>(
                self,
                mut items: S,
            ) -> Result<Checked, S::Error> {
                let mut vec = Vec::new();
                while let Some(item) = items.next_element::<Checked>()? {
                    vec.push(item.0)
                }
                Ok(Checked(Value::Array(vec)))
            }
            fn visit_bool<E>(self, v: bool) -> Result<Checked, E> {
                Ok(Checked(v.into()))
            }
            fn visit_u64<E>(self, v: u64) -> Result<Checked, E> {
                Ok(Checked(v.into()))
            }
            fn visit_i64<E>(self, v: i64) -> Result<Checked, E> {
                Ok(Checked(v.into()))
            }
            fn visit_f64<E>(self, v: f64) -> Result<Checked, E> {
                Ok(Checked(v.into()))
            }
            fn visit_str<E>(self, v: &str) -> Result<Checked, E> {
                Ok(Checked(v.into()))
            }
            fn visit_unit<E>(self) -> Result<Checked, E> {
                Ok(Checked(Value::Null))
            }
        }
        d.deserialize_any(Visitor)
    }
}
