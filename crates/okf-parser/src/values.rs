//! Consumer rules for absent, empty and single values (OKF v0.3 §11.2).
//!
//! 1. A null value, an empty string, and an empty list are the same as an
//!    absent key: [`present`].
//! 2. Where a field is a list (`tags`, `sources`, `verified`, `parameters`),
//!    one item is a list with one item: [`list`]. A scalar `tags` value is
//!    one tag and is never split at commas: [`tags`].

use serde_yaml::Value;

/// `value`, unless it is absent, null, an empty string or an empty list.
pub fn present(value: Option<&Value>) -> Option<&Value> {
    match value? {
        Value::Null => None,
        Value::String(text) if text.is_empty() => None,
        Value::Sequence(items) if items.is_empty() => None,
        other => Some(other),
    }
}

/// The items of a list field. A single value that isn't a list is a list
/// with one item. Absent and empty values give no items.
pub fn list(value: Option<&Value>) -> Vec<&Value> {
    match present(value) {
        None => Vec::new(),
        Some(Value::Sequence(items)) => items.iter().collect(),
        Some(single) => vec![single],
    }
}

/// A non-empty string value.
pub fn string(value: Option<&Value>) -> Option<&str> {
    present(value)?.as_str()
}

/// The `tags` of a concept: a list of strings, or one string as one tag.
/// Items that aren't strings, and empty strings, are skipped.
pub fn tags(value: Option<&Value>) -> Vec<String> {
    list(value)
        .into_iter()
        .filter_map(|tag| string(Some(tag)))
        .map(str::to_string)
        .collect()
}

/// A short, one-line text form of a value, to show a value that has the
/// wrong shape: lists and mappings in YAML flow style (`[a, b]`,
/// `{by: x}`).
pub fn display(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        Value::Sequence(items) => {
            let items: Vec<String> = items.iter().map(display).collect();
            format!("[{}]", items.join(", "))
        }
        Value::Mapping(entries) => {
            let entries: Vec<String> = entries
                .iter()
                .map(|(k, v)| format!("{}: {}", display(k), display(v)))
                .collect();
            format!("{{{}}}", entries.join(", "))
        }
        Value::Tagged(tagged) => format!("{} {}", tagged.tag, display(&tagged.value)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn yaml(text: &str) -> Value {
        serde_yaml::from_str(text).unwrap()
    }

    #[test]
    fn null_empty_string_and_empty_list_are_absent() {
        assert!(present(None).is_none());
        assert!(present(Some(&yaml("null"))).is_none());
        assert!(present(Some(&yaml("\"\""))).is_none());
        assert!(present(Some(&yaml("[]"))).is_none());
        assert!(present(Some(&yaml("0"))).is_some());
        assert!(present(Some(&yaml("{}"))).is_some());
    }

    #[test]
    fn one_item_is_a_list_with_one_item() {
        assert_eq!(list(Some(&yaml("a"))).len(), 1);
        assert_eq!(list(Some(&yaml("{by: x}"))).len(), 1);
        assert_eq!(list(Some(&yaml("[a, b]"))).len(), 2);
        assert!(list(Some(&yaml("null"))).is_empty());
    }

    #[test]
    fn displays_values_on_one_line() {
        assert_eq!(display(&yaml("[a, 1, {by: x}]")), "[a, 1, {by: x}]");
        assert_eq!(display(&yaml("null")), "null");
        assert_eq!(display(&yaml("0.10")), "0.1");
    }

    #[test]
    fn a_scalar_tags_value_is_one_tag_and_is_not_split() {
        assert_eq!(tags(Some(&yaml("\"a, b\""))), ["a, b"]);
        assert_eq!(tags(Some(&yaml("[a, b]"))), ["a", "b"]);
        assert_eq!(tags(Some(&yaml("[a, 1, '', b]"))), ["a", "b"]);
        assert!(tags(None).is_empty());
    }
}
