use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::HashMap;
#[cfg(feature = "docs")]
use utoipa::ToSchema;

#[cfg_attr(feature = "docs", derive(ToSchema))]
#[derive(Debug, Clone, Serialize)]
pub struct AmiResponse {
    #[serde(rename = "Response")]
    pub response: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "ActionID")]
    pub action_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "Message")]
    pub message: Option<String>,
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command_output: Option<Vec<String>>,
    #[serde(flatten)]
    #[cfg_attr(feature = "docs", schema(additional_properties = true))]
    pub fields: HashMap<String, Value>,
}

impl AmiResponse {
    pub(crate) fn is_success(&self) -> bool {
        self.response.eq_ignore_ascii_case("Success")
    }
}

impl<'de> Deserialize<'de> for AmiResponse {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let mut map: HashMap<String, Value> = HashMap::deserialize(deserializer)?;

        let response = map
            .get("Response")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();

        let action_id = map
            .get("ActionID")
            .and_then(|v| v.as_str())
            .map(String::from);

        let message = map
            .get("Message")
            .and_then(|v| v.as_str())
            .map(String::from);

        let command_output = map.get("Output").and_then(|v| match v {
            Value::Array(arr) => Some(
                arr.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect(),
            ),
            Value::String(s) => Some(vec![s.clone()]),
            _ => None,
        });

        // Backwards compatibility: keep "Output" as last value String in fields
        if let Some(Value::Array(arr)) = map.get("Output") {
            if let Some(last) = arr.last() {
                map.insert("Output".to_string(), last.clone());
            }
        }

        let skip_keys: &[&str] = &["Response", "ActionID", "Message"];
        let fields: HashMap<String, Value> = map
            .into_iter()
            .filter(|(k, _)| !skip_keys.contains(&k.as_str()))
            .collect();

        Ok(AmiResponse {
            response,
            action_id,
            message,
            command_output,
            fields,
        })
    }
}
