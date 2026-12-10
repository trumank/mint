//! Strict reuse checks for BP-Crash-Reporter 1.8's legacy context reader.
use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};
use std::fmt;

// serde_json::Value alone silently accepts duplicate keys. The reporter rejects them.
struct UniqueValue(Value);
impl<'de> Deserialize<'de> for UniqueValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct UniqueVisitor;
        impl<'de> Visitor<'de> for UniqueVisitor {
            type Value = UniqueValue;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON value without duplicate keys")
            }
            fn visit_bool<E: de::Error>(self, value: bool) -> Result<Self::Value, E> {
                Ok(UniqueValue(Value::Bool(value)))
            }
            fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
                Ok(UniqueValue(Value::from(value)))
            }
            fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
                let value =
                    u64::try_from(value).map_err(|_| E::custom("negative manifest number"))?;
                self.visit_u64(value)
            }
            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(UniqueValue(Value::from(value)))
            }
            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(UniqueValue(Value::Null))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut values = Vec::new();
                while let Some(UniqueValue(value)) = seq.next_element()? {
                    if values.len() >= 65537 {
                        return Err(de::Error::custom("oversized context array"));
                    }
                    values.push(value);
                }
                Ok(UniqueValue(Value::Array(values)))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut values = Map::new();
                while let Some((key, UniqueValue(value))) =
                    map.next_entry::<String, UniqueValue>()?
                {
                    if values.len() >= 128 || values.insert(key, value).is_some() {
                        return Err(de::Error::custom("duplicate or excessive context fields"));
                    }
                }
                Ok(UniqueValue(Value::Object(values)))
            }
        }
        deserializer.deserialize_any(UniqueVisitor)
    }
}

pub(super) fn parse(bytes: &[u8]) -> Option<Value> {
    if bytes.len() > 64 * 1024 * 1024 || bytes.contains(&0) {
        return None;
    }
    let UniqueValue(value) = serde_json::from_slice(bytes).ok()?;
    validate(&value).then_some(value)
}

fn tree(value: &Value, depth: usize) -> bool {
    depth <= 24
        && match value {
            Value::Object(map) => map.len() <= 128 && map.values().all(|v| tree(v, depth + 1)),
            Value::Array(values) => {
                values.len() <= 65537 && values.iter().all(|v| tree(v, depth + 1))
            }
            Value::Number(number) => number.as_u64().is_some(),
            _ => true,
        }
}

fn archive(value: &Value, installed: bool) -> bool {
    let Some(exists) = value["exists"].as_bool() else {
        return false;
    };
    value["path"]
        .as_str()
        .is_some_and(|s| !s.is_empty() && !s.contains('\0'))
        && value
            .get("byte_size")
            .is_some_and(|v| v.as_u64().is_some() || (!exists && v.is_null()))
        && value
            .get("modified_unix_ms")
            .is_some_and(|v| v.as_u64().is_some() || (!installed && v.is_null()))
        && (!installed || exists)
}

pub(super) fn validate(value: &Value) -> bool {
    if !tree(value, 0)
        || value["schema_version"].as_u64() != Some(2)
        || value["producer"].as_str() != Some("mintfixed")
        || value["captured_after_successful_install"].as_bool() != Some(true)
        || value["generated_unix_ms"].as_u64().is_none()
        || !archive(&value["installed_pak"], true)
    {
        return false;
    }
    let Some(mods) = value["installed_mods"].as_array() else {
        return false;
    };
    if mods.len() > 4096 {
        return false;
    }
    let mut total = 0usize;
    for (order, entry) in mods.iter().enumerate() {
        if entry["integration_order"].as_u64() != Some(order as u64)
            || entry["name"].as_str().is_none_or(|s| s.is_empty())
            || entry["provider"].as_str().is_none()
            || entry["archive_type"].as_str().is_none()
            || !archive(&entry["archive"], false)
        {
            return false;
        }
        let index = &entry["archive_index"];
        let Some(status @ ("complete" | "partial" | "unreadable")) = index["status"].as_str()
        else {
            return false;
        };
        let Some(paks) = index["paks"].as_array() else {
            return false;
        };
        if paks.len() > 64 || (status == "complete" && paks.is_empty()) {
            return false;
        }
        for pak in paks {
            if !pak.get("member").is_some_and(|v| {
                v.is_null()
                    || v.as_str()
                        .is_some_and(|s| s.len() <= 1024 && !s.contains('\0'))
            }) {
                return false;
            }
            let Some(complete) = pak["complete"].as_bool() else {
                return false;
            };
            let Some(packages) = pak["packages"].as_array() else {
                return false;
            };
            if packages.len() > 65536
                || (complete && packages.is_empty())
                || (status == "complete" && !complete)
            {
                return false;
            }
            total += packages.len();
            if total > 300000
                || packages.iter().any(|v| {
                    !v.as_str()
                        .is_some_and(|s| !s.is_empty() && s.len() <= 1024 && !s.contains('\0'))
                })
            {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn context_reuse_rejects_duplicate_and_invalid_number() {
        assert!(serde_json::from_str::<UniqueValue>(r#"{"a":1,"a":2}"#).is_err());
        assert!(serde_json::from_str::<UniqueValue>(r#"{"a":[{"x":1,"x":2}]}"#).is_err());
        assert!(serde_json::from_str::<UniqueValue>(r#"{"a":-1}"#).is_err());
        assert!(serde_json::from_str::<UniqueValue>(r#"{"a":1.5}"#).is_err());
        assert!(serde_json::from_str::<UniqueValue>(r#"{"a":[0,true,null,"text"]}"#).is_ok());
    }
}
