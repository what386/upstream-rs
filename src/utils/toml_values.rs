use std::collections::HashMap;

pub(crate) fn flatten_table(value: &toml::Value) -> HashMap<String, String> {
    flatten_value(value, "", 10, 0)
}

fn flatten_value(
    value: &toml::Value,
    prefix: &str,
    max_depth: usize,
    current_depth: usize,
) -> HashMap<String, String> {
    let mut result = HashMap::new();

    if current_depth >= max_depth {
        return result;
    }

    match value {
        toml::Value::String(s) => {
            result.insert(prefix.to_string(), s.clone());
        }
        toml::Value::Integer(i) => {
            result.insert(prefix.to_string(), i.to_string());
        }
        toml::Value::Float(f) => {
            result.insert(prefix.to_string(), f.to_string());
        }
        toml::Value::Boolean(b) => {
            result.insert(prefix.to_string(), b.to_string());
        }
        toml::Value::Table(table) => {
            for (key, val) in table {
                let new_prefix = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{}.{}", prefix, key)
                };

                result.extend(flatten_value(
                    val,
                    &new_prefix,
                    max_depth,
                    current_depth + 1,
                ));
            }
        }
        _ => {}
    }

    result
}

pub(crate) fn format_value(value: &toml::Value) -> String {
    match value {
        toml::Value::String(s) => s.clone(),
        toml::Value::Integer(i) => i.to_string(),
        toml::Value::Float(f) => f.to_string(),
        toml::Value::Boolean(b) => b.to_string(),
        toml::Value::Table(_) | toml::Value::Array(_) => {
            toml::to_string_pretty(value).unwrap_or_else(|_| "{}".to_string())
        }
        toml::Value::Datetime(dt) => dt.to_string(),
    }
}
