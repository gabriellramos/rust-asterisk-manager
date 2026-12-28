use serde::de::Error;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{from_value, Map, Value};
use std::collections::HashMap;
#[cfg(feature = "docs")]
use utoipa::ToSchema;

#[cfg_attr(feature = "docs", derive(ToSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewchannelEventData {
    #[serde(rename = "Channel")]
    pub channel: String,
    #[serde(rename = "Uniqueid")]
    pub uniqueid: String,
    #[serde(rename = "ChannelState")]
    pub channel_state: Option<String>,
    #[serde(rename = "ChannelStateDesc")]
    pub channel_state_desc: Option<String>,
    #[serde(rename = "CallerIDNum")]
    pub caller_id_num: Option<String>,
    #[serde(rename = "CallerIDName")]
    pub caller_id_name: Option<String>,
    #[serde(flatten)]
    pub other: HashMap<String, String>,
}

#[cfg_attr(feature = "docs", derive(ToSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HangupEventData {
    #[serde(rename = "Channel")]
    pub channel: String,
    #[serde(rename = "Uniqueid")]
    pub uniqueid: String,
    #[serde(rename = "Cause")]
    pub cause: Option<String>,
    #[serde(rename = "Cause-txt")]
    pub cause_txt: Option<String>,
    #[serde(flatten)]
    pub other: HashMap<String, String>,
}

#[cfg_attr(feature = "docs", derive(ToSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerStatusEventData {
    #[serde(rename = "Peer")]
    pub peer: String,
    #[serde(rename = "PeerStatus")]
    pub peer_status: String,
    #[serde(flatten)]
    pub other: HashMap<String, String>,
}

#[cfg_attr(feature = "docs", derive(ToSchema))]
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum AmiEvent {
    Newchannel(NewchannelEventData),
    Hangup(HangupEventData),
    PeerStatus(PeerStatusEventData),
    UnknownEvent {
        #[serde(rename = "Event")]
        event_type: String,
        /// Every header, also the `Event`.
        #[serde(flatten, serialize_with = "serialize_without_event")]
        fields: HashMap<String, String>,
    },
    InternalConnectionLost {
        error: String,
    },
}

/// The name of the event is already in its own field.
fn serialize_without_event<S: Serializer>(
    fields: &HashMap<String, String>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_map(fields.iter().filter(|(name, _)| *name != "Event"))
}

impl<'de> Deserialize<'de> for AmiEvent {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        match Value::deserialize(deserializer)? {
            Value::Object(fields) => Self::from_fields(fields).map_err(D::Error::custom),
            _ => Err(D::Error::custom("AmiEvent: Expected a JSON object/map")),
        }
    }
}

impl AmiEvent {
    pub(crate) fn from_fields(mut fields: Map<String, Value>) -> Result<Self, serde_json::Error> {
        // An event holds a single string for each header: keep the last value.
        for field in fields.values_mut() {
            if let Value::Array(values) = field {
                *field = values.pop().unwrap_or_default();
            }
        }

        let event_type = match fields.get("Event") {
            Some(Value::String(event_type)) => event_type.clone(),
            Some(_) => {
                let reason = "AmiEvent: 'Event' field is not a string";
                return Err(serde_json::Error::custom(reason));
            }
            None => "UnknownOrMalformed".to_string(),
        };
        match event_type.as_str() {
            "Newchannel" => from_value(Value::Object(fields)).map(Self::Newchannel),
            "Hangup" => from_value(Value::Object(fields)).map(Self::Hangup),
            "PeerStatus" => from_value(Value::Object(fields)).map(Self::PeerStatus),
            _ => {
                let text = |(name, value)| match value {
                    Value::String(value) => Some((name, value)),
                    _ => None,
                };
                let fields = fields.into_iter().filter_map(text).collect();
                Ok(Self::UnknownEvent { event_type, fields })
            }
        }
    }
}
