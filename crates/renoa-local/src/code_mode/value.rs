use std::collections::HashSet;

use monty_types::{
    CallArgs, MontyObject, ObjectRef,
    unstable::{MontyNode, child, node},
};
use renoa_agent_loop::{
    CodePluginCall, MAX_CODE_PLUGIN_ARGUMENT_BYTES, MAX_CODE_PLUGIN_REFERENCE_BYTES,
};
use serde_json::{Map, Number, Value};

const MAX_VALUE_DEPTH: usize = 16;
const MAX_JSON_NODES: usize = 65_536;
const SIZE_LIMIT_ERROR: &str = "Python value exceeds Code Mode's size limit";

struct JsonBudget {
    remaining_nodes: usize,
    remaining_bytes: usize,
}

impl JsonBudget {
    const fn new(max_bytes: usize) -> Self {
        Self {
            remaining_nodes: MAX_JSON_NODES,
            remaining_bytes: max_bytes,
        }
    }

    fn charge_node(&mut self) -> Result<(), String> {
        self.remaining_nodes = self
            .remaining_nodes
            .checked_sub(1)
            .ok_or_else(|| SIZE_LIMIT_ERROR.to_owned())?;
        Ok(())
    }

    fn charge_bytes(&mut self, bytes: usize) -> Result<(), String> {
        self.remaining_bytes = self
            .remaining_bytes
            .checked_sub(bytes)
            .ok_or_else(|| SIZE_LIMIT_ERROR.to_owned())?;
        Ok(())
    }
}

pub(super) fn plugin_call(call_id: u32, args: &CallArgs) -> Result<CodePluginCall, String> {
    if args.kwargs().len() != 0 || args.args().len() != 2 {
        return Err(
            "plugin(reference, arguments) requires exactly two positional arguments".to_owned(),
        );
    }
    let mut positional = args.args();
    let reference = positional
        .next()
        .and_then(|value| value.as_str().map(str::to_owned))
        .ok_or_else(|| "plugin reference must be a string".to_owned())?;
    if reference.is_empty() || reference.len() > MAX_CODE_PLUGIN_REFERENCE_BYTES {
        return Err("plugin reference is empty or too long".to_owned());
    }
    let arguments = to_json(
        positional.next().expect("checked argument count"),
        MAX_CODE_PLUGIN_ARGUMENT_BYTES,
    )?;
    if !arguments.is_object() {
        return Err("plugin arguments must be a dictionary".to_owned());
    }
    let encoded = serde_json::to_vec(&arguments).map_err(|error| error.to_string())?;
    if encoded.len() > MAX_CODE_PLUGIN_ARGUMENT_BYTES {
        return Err("plugin arguments exceed 256 KiB".to_owned());
    }
    Ok(CodePluginCall {
        call_id,
        reference,
        arguments,
    })
}

pub(super) fn to_json(value: ObjectRef<'_>, max_bytes: usize) -> Result<Value, String> {
    let mut budget = JsonBudget::new(max_bytes);
    to_json_inner(value, 0, &mut budget)
}

fn to_json_inner(
    value: ObjectRef<'_>,
    depth: usize,
    budget: &mut JsonBudget,
) -> Result<Value, String> {
    if depth > MAX_VALUE_DEPTH {
        return Err("Python value nesting exceeds Code Mode's limit".to_owned());
    }
    budget.charge_node()?;
    match node(value) {
        MontyNode::None => Ok(Value::Null),
        MontyNode::Bool(flag) => Ok(Value::Bool(*flag)),
        MontyNode::Int(_) | MontyNode::BigInt(_) => value
            .as_int()
            .map(|number| Value::Number(number.into()))
            .ok_or_else(|| "Python integer does not fit in a signed 64-bit JSON number".to_owned()),
        MontyNode::Float(number) => Number::from_f64(*number)
            .map(Value::Number)
            .ok_or_else(|| "Python float is not a finite JSON number".to_owned()),
        MontyNode::String(text) => {
            budget.charge_bytes(text.len())?;
            Ok(Value::String(text.clone()))
        }
        MontyNode::List(ids) | MontyNode::Tuple(ids) => ids
            .iter()
            .map(|id| to_json_inner(child(value, *id), depth + 1, budget))
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        MontyNode::Dict(pairs) => {
            let mut output = Map::new();
            let mut seen = HashSet::with_capacity(pairs.len());
            for (key_id, entry_id) in pairs {
                budget.charge_node()?;
                let MontyNode::String(key) = node(child(value, *key_id)) else {
                    return Err("Python dictionary keys must be strings".to_owned());
                };
                budget.charge_bytes(key.len())?;
                if !seen.insert(key.clone()) {
                    return Err("Python dictionary repeats a JSON key".to_owned());
                }
                output.insert(
                    key.clone(),
                    to_json_inner(child(value, *entry_id), depth + 1, budget)?,
                );
            }
            Ok(Value::Object(output))
        }
        _ => Err(format!(
            "Python `{}` cannot cross the Code Mode JSON boundary",
            value.type_name()
        )),
    }
}

pub(super) fn from_json(value: &Value, depth: usize) -> Result<MontyObject, String> {
    if depth > MAX_VALUE_DEPTH {
        return Err("plugin result nesting exceeds Code Mode's limit".to_owned());
    }
    match value {
        Value::Null => Ok(MontyObject::none()),
        Value::Bool(value) => Ok(MontyObject::bool(*value)),
        Value::Number(value) => {
            if let Some(value) = value.as_i64() {
                Ok(MontyObject::int(value))
            } else if value.is_u64() {
                Err(
                    "plugin result integer exceeds Python boundary's signed 64-bit limit"
                        .to_owned(),
                )
            } else {
                value
                    .as_f64()
                    .map(MontyObject::float)
                    .ok_or_else(|| "plugin result has an unsupported number".to_owned())
            }
        }
        Value::String(value) => Ok(MontyObject::string(value.clone())),
        Value::Array(values) => values
            .iter()
            .map(|value| from_json(value, depth + 1))
            .collect::<Result<Vec<_>, _>>()
            .map(MontyObject::list),
        Value::Object(values) => values
            .iter()
            .map(|(key, value)| {
                Ok((
                    MontyObject::string(key.clone()),
                    from_json(value, depth + 1)?,
                ))
            })
            .collect::<Result<Vec<_>, String>>()
            .map(MontyObject::dict),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::from_json;

    #[test]
    fn rejects_large_unsigned_mcp_integers_instead_of_rounding_them() {
        let result = from_json(&json!(u64::MAX), 0);
        assert!(result.is_err_and(|error| error.contains("signed 64-bit limit")));
    }
}
