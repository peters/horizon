//! Shared MCP input schema flattening and JSON-string object tolerance for
//! internally tagged operation enums.

use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

/// Build a flat root `object` JSON Schema from an internally tagged enum `T`.
///
/// MCP clients inspect root `properties` to determine argument types. Internally
/// tagged enums emit a root `oneOf` (or a root `$ref` when wrapped in a
/// transparent newtype) with no top-level `properties`, which causes clients to
/// serialize nested object arguments as JSON strings.
///
/// This helper collects every variant's tag value into `properties[tag_field]`
/// as a string enum, lifts every variant's arguments into root `properties`
/// with their real types (unwrapping nullable wrappers since non-tag arguments
/// are already optional at the root), and sets `required: [tag_field]`.
/// Per-operation validation remains strictly enforced by `T`'s serde
/// `Deserialize` implementation.
#[must_use]
pub(crate) fn flat_tagged_enum_schema<T: JsonSchema>(generator: &mut SchemaGenerator, tag_field: &str) -> Schema {
    let enum_schema = T::json_schema(generator);
    let enum_obj = enum_schema.as_object();
    let description = enum_obj.and_then(|obj| obj.get("description")).cloned();

    let mut operations = Vec::new();
    let mut properties = Map::new();

    if let Some(variants) = enum_obj
        .and_then(|obj| obj.get("oneOf").or_else(|| obj.get("anyOf")))
        .and_then(Value::as_array)
    {
        for variant in variants {
            collect_variant_properties(
                variant,
                generator.definitions(),
                tag_field,
                &mut operations,
                &mut properties,
            );
        }
    }

    let mut tag_schema = Map::new();
    tag_schema.insert("type".into(), Value::String("string".into()));
    if !operations.is_empty() {
        tag_schema.insert("enum".into(), Value::Array(operations));
    }
    properties.insert(tag_field.into(), Value::Object(tag_schema));

    let mut root = Map::new();
    root.insert("type".into(), Value::String("object".into()));
    if let Some(desc) = description {
        root.insert("description".into(), desc);
    }
    root.insert("properties".into(), Value::Object(properties));
    root.insert("required".into(), Value::Array(vec![Value::String(tag_field.into())]));

    let mut schema = Schema::default();
    *schema.ensure_object() = root;
    schema
}

fn collect_variant_properties(
    variant: &Value,
    defs: &Map<String, Value>,
    tag_field: &str,
    operations: &mut Vec<Value>,
    properties: &mut Map<String, Value>,
) {
    let Some(obj) = variant.as_object() else {
        return;
    };
    if let Some(props) = obj.get("properties").and_then(Value::as_object) {
        merge_properties(props, tag_field, operations, properties);
    }
    if let Some(all_of) = obj.get("allOf").and_then(Value::as_array) {
        for sub in all_of {
            let resolved = sub
                .as_object()
                .and_then(|sub_obj| sub_obj.get("$ref"))
                .and_then(Value::as_str)
                .and_then(|r| r.strip_prefix("#/$defs/"))
                .and_then(|name| defs.get(name))
                .unwrap_or(sub);
            if let Some(props) = resolved
                .as_object()
                .and_then(|o| o.get("properties"))
                .and_then(Value::as_object)
            {
                merge_properties(props, tag_field, operations, properties);
            }
        }
    }
}

fn merge_properties(
    props: &Map<String, Value>,
    tag_field: &str,
    operations: &mut Vec<Value>,
    target: &mut Map<String, Value>,
) {
    for (name, prop_schema) in props {
        if name == tag_field {
            collect_tag_values(prop_schema, operations);
            continue;
        }
        let normalized = unwrap_nullable_property(prop_schema);
        match target.get_mut(name) {
            None => {
                target.insert(name.clone(), normalized);
            }
            Some(existing) => {
                if let (Some(existing_obj), Some(new_desc)) = (
                    existing.as_object_mut(),
                    normalized.as_object().and_then(|o| o.get("description")),
                ) && !existing_obj.contains_key("description")
                {
                    existing_obj.insert("description".into(), new_desc.clone());
                }
            }
        }
    }
}

fn collect_tag_values(prop_schema: &Value, operations: &mut Vec<Value>) {
    let Some(obj) = prop_schema.as_object() else {
        return;
    };
    if let Some(constant) = obj.get("const") {
        if !operations.contains(constant) {
            operations.push(constant.clone());
        }
    } else if let Some(values) = obj.get("enum").and_then(Value::as_array) {
        for value in values {
            if !operations.contains(value) {
                operations.push(value.clone());
            }
        }
    }
}

fn is_null_schema(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|obj| obj.len() == 1 && obj.get("type").and_then(Value::as_str) == Some("null"))
}

fn unwrap_nullable_property(prop_schema: &Value) -> Value {
    let Some(obj) = prop_schema.as_object() else {
        return prop_schema.clone();
    };

    if let Some(variants) = obj.get("anyOf").or_else(|| obj.get("oneOf")).and_then(Value::as_array)
        && variants.len() == 2
    {
        let inner = if is_null_schema(&variants[0]) {
            Some(&variants[1])
        } else if is_null_schema(&variants[1]) {
            Some(&variants[0])
        } else {
            None
        };
        if let Some(inner_val) = inner {
            let mut result = inner_val.clone();
            if let Some(result_obj) = result.as_object_mut() {
                for key in ["description", "title"] {
                    if let Some(val) = obj.get(key)
                        && !result_obj.contains_key(key)
                    {
                        result_obj.insert(key.into(), val.clone());
                    }
                }
            }
            return result;
        }
    }

    if let Some(types) = obj.get("type").and_then(Value::as_array)
        && types.len() == 2
    {
        let non_null = if types[0].as_str() == Some("null") {
            Some(&types[1])
        } else if types[1].as_str() == Some("null") {
            Some(&types[0])
        } else {
            None
        };
        if let Some(ty) = non_null {
            let mut cloned = obj.clone();
            cloned.insert("type".into(), ty.clone());
            return Value::Object(cloned);
        }
    }

    prop_schema.clone()
}

/// Deserialize a JSON object `T`, or a JSON string whose parsed value is a JSON
/// object `T`. Strings that do not parse to a JSON object are rejected.
pub(crate) fn deserialize_object_or_json_string<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: DeserializeOwned,
{
    let value = Value::deserialize(deserializer)?;
    decode_object_value(value).map_err(serde::de::Error::custom)
}

/// Deserialize `Option<T>` where `Some` accepts either a JSON object or a JSON
/// string that parses to a JSON object.
pub(crate) fn deserialize_option_object_or_json_string<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: DeserializeOwned,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(other) => decode_object_value(other).map(Some).map_err(serde::de::Error::custom),
    }
}

fn decode_object_value<T: DeserializeOwned>(value: Value) -> Result<T, String> {
    match value {
        Value::Object(_) => serde_json::from_value(value).map_err(|err| err.to_string()),
        Value::String(raw) => {
            let parsed: Value = serde_json::from_str(&raw)
                .map_err(|err| format!("expected JSON object, got invalid JSON string: {err}"))?;
            if !parsed.is_object() {
                return Err("expected JSON object, got JSON string that does not decode to an object".into());
            }
            serde_json::from_value(parsed).map_err(|err| err.to_string())
        }
        _ => Err("expected JSON object or JSON-encoded object string".into()),
    }
}
