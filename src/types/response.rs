use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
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

impl<'de> Deserialize<'de> for AmiResponse {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Map::deserialize(deserializer).map(Self::from_fields)
    }
}

impl AmiResponse {
    pub(crate) fn is_success(&self) -> bool {
        self.response.eq_ignore_ascii_case("Success")
    }

    /// The text of a header.
    pub(crate) fn field(&self, name: &str) -> Option<&str> {
        self.fields.get(name).and_then(Value::as_str)
    }

    pub(crate) fn from_fields(mut fields: Map<String, Value>) -> Self {
        let mut take = |name| match fields.remove(name) {
            Some(Value::String(value)) => Some(value),
            _ => None,
        };
        let response = take("Response").unwrap_or_default();
        let action_id = take("ActionID");
        let message = take("Message");

        let text = |value: &Value| value.as_str().map(String::from);
        let command_output = match fields.get("Output") {
            Some(Value::String(line)) => Some(vec![line.clone()]),
            Some(output) => output
                .as_array()
                .map(|lines| lines.iter().filter_map(text).collect()),
            None => None,
        };
        // The first versions only had the last line, as a string.
        if let Some(Value::Array(lines)) = fields.get_mut("Output") {
            if let Some(last) = lines.pop() {
                fields.insert("Output".to_string(), last);
            }
        }

        Self {
            response,
            action_id,
            message,
            command_output,
            fields: fields.into_iter().collect(),
        }
    }
}
