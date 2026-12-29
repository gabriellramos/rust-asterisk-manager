use crate::{AmiError, AmiEvent};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
#[cfg(feature = "docs")]
use utoipa::ToSchema;

/// An event as the server sent it, with every header in order.
///
/// [`AmiEvent`] holds one value for each header. This also has the repeated ones,
/// such as `ChanVariable`.
///
/// Its JSON is a list of pairs, which keeps the order and the repeated headers:
/// `[["Event","Hangup"],["ChanVariable","A=1"],["ChanVariable","B=2"]]`.
#[cfg_attr(feature = "docs", derive(ToSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AmiMessage(Vec<(String, String)>);

impl AmiMessage {
    pub(crate) fn parse(block: &str) -> Self {
        let header = |line: &str| {
            let (name, value) = line.split_once(": ")?;
            Some((name.to_string(), value.to_string()))
        };
        Self(block.lines().filter_map(header).collect())
    }

    /// The name of the event, such as `Hangup`.
    pub fn name(&self) -> &str {
        self.get("Event").unwrap_or_default()
    }

    /// The value of a header, or the last one if it is repeated, as in
    /// [`AmiEvent`]. The name is not case-sensitive.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.get_prefixed("", name)
    }

    /// Like [`get`](Self::get), for the header that is `name` after `prefix`.
    pub(crate) fn get_prefixed(&self, prefix: &str, name: &str) -> Option<&str> {
        let mut headers = self.0.iter().rev();
        let found = headers.find(|(header, _)| is_header(header, prefix, name));
        found.map(|(_, value)| &**value)
    }

    pub(crate) fn get_all_prefixed<'a>(
        &'a self,
        prefix: &'a str,
        name: &'a str,
    ) -> impl Iterator<Item = &'a str> + 'a {
        self.headers()
            .filter(move |(header, _)| is_header(header, prefix, name))
            .map(|(_, value)| value)
    }

    /// Every value of a header, in order. The name is not case-sensitive.
    pub fn get_all<'a>(&'a self, name: &str) -> impl Iterator<Item = &'a str> + 'a {
        let name = name.to_string();
        self.headers()
            .filter(move |(header, _)| header.eq_ignore_ascii_case(&name))
            .map(|(_, value)| value)
    }

    /// The headers after the first one with this name.
    pub(crate) fn after<'a>(&'a self, name: &'a str) -> impl Iterator<Item = (&'a str, &'a str)> {
        let is_other = move |(header, _): &(&str, &str)| !header.eq_ignore_ascii_case(name);
        self.headers().skip_while(is_other).skip(1)
    }

    /// The same message, only with the headers before the first one with this name.
    pub(crate) fn until(&self, name: &str) -> Self {
        let headers = self.0.iter();
        let headers = headers.take_while(|(header, _)| !header.eq_ignore_ascii_case(name));
        Self(headers.cloned().collect())
    }

    /// Every header and its value, in order.
    pub fn headers(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|(name, value)| (&**name, &**value))
    }

    /// Converts it to the event of
    /// [`all_events_stream`](crate::Manager::all_events_stream), which fails if it
    /// lacks a header that its type needs.
    ///
    /// [`events::Event`](crate::events::Event) has types for more events, and its
    /// conversion never fails.
    pub fn event(&self) -> Result<AmiEvent, AmiError> {
        Ok(AmiEvent::from_fields(self.fields())?)
    }

    /// The headers as [`AmiEvent`] and [`AmiResponse`](crate::AmiResponse) have them:
    /// without the spaces around, with the values of a repeated one in an array, and
    /// without an empty one at the end.
    pub(crate) fn fields(&self) -> Map<String, Value> {
        let headers = match self.0.split_last() {
            Some(((_, value), rest)) if value.trim().is_empty() => rest,
            _ => &self.0,
        };
        Self::group(headers)
    }

    /// The [`fields`](Self::fields) of a message that was read from `block`. An empty
    /// header stays if another line follows it, which only the block tells.
    pub(crate) fn fields_of(&self, block: &str) -> Map<String, Value> {
        let last_line = block.lines().rev().find(|line| !line.trim().is_empty());
        if last_line.is_some_and(|line| line.contains(": ")) {
            self.fields()
        } else {
            Self::group(&self.0)
        }
    }

    fn group(headers: &[(String, String)]) -> Map<String, Value> {
        let mut fields = Map::new();
        for (name, value) in headers {
            let value = Value::from(value.trim());
            match fields.get_mut(name.trim()) {
                None => {
                    fields.insert(name.trim().to_string(), value);
                }
                Some(Value::Array(values)) => values.push(value),
                Some(first) => *first = Value::Array(vec![first.take(), value]),
            }
        }
        fields
    }
}

/// Whether `header` is `name` after `prefix`.
fn is_header(header: &str, prefix: &str, name: &str) -> bool {
    let start = header.get(..prefix.len());
    start.is_some_and(|start| start.eq_ignore_ascii_case(prefix))
        && header[prefix.len()..].eq_ignore_ascii_case(name)
}

/// What a stream of messages returns. See
/// [`Manager::messages_stream`](crate::Manager::messages_stream).
///
/// For each connection there is a `Connected`, its messages, and a `Disconnected`.
/// A slow reader may lose any of them, so query the state that you need after
/// `Missed`, as after `Connected`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Update {
    /// The manager logged in.
    ///
    /// After a reconnection, the events of the time without a connection are
    /// lost: query the state that you need again.
    Connected,
    /// An event.
    Message(AmiMessage),
    /// The connection was lost, or replaced by another login.
    #[non_exhaustive]
    Disconnected { reason: String },
    /// The manager will not try to connect again, because the
    /// [`Backoff`](crate::resilient::Backoff) reached its limit of attempts.
    ///
    /// The stream does not end, but nothing else comes unless you connect again.
    /// The manager does not reconnect by itself after that: create a new one, or
    /// start its watchdog.
    #[non_exhaustive]
    GaveUp { reason: String },
    /// This many updates were lost, because the stream is read too slowly for its
    /// buffer. The stream goes on with the next ones.
    Missed(u64),
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const BLOCK: &str = "Event: Newchannel\r\nChannel: PJSIP/1\r\nChanVariable: A=1: x\r\n\
        Uniqueid: 1.1\r\nCallerIDName: \r\nChanVariable: B= 2 \r\nAppData: \r\n\r\n";

    #[test]
    fn test_message_has_every_header_in_order() {
        let message = AmiMessage::parse(BLOCK);
        let headers: Vec<_> = message.headers().collect();
        let expected = [
            ("Event", "Newchannel"),
            ("Channel", "PJSIP/1"),
            ("ChanVariable", "A=1: x"),
            ("Uniqueid", "1.1"),
            ("CallerIDName", ""),
            ("ChanVariable", "B= 2 "),
            ("AppData", ""),
        ];
        assert_eq!(headers, expected);
        assert_eq!(message.name(), "Newchannel");
    }

    #[test]
    fn test_message_finds_one_or_every_value() {
        let message = AmiMessage::parse(BLOCK);
        assert_eq!(message.get("channel"), Some("PJSIP/1"));
        assert_eq!(message.get("ChanVariable"), Some("B= 2 "));
        assert_eq!(message.get("AppData"), Some(""));
        assert_eq!(message.get("Missing"), None);
        let values: Vec<_> = message.get_all("CHANVARIABLE").collect();
        assert_eq!(values, ["A=1: x", "B= 2 "]);
        assert_eq!(message.get_all("Missing").count(), 0);

        // The values do not depend on the name.
        let values: Vec<&str> = {
            let name = format!("Chan{}", "Variable");
            message.get_all(&name).collect()
        };
        assert_eq!(values.len(), 2);
    }

    #[test]
    fn test_fields_have_the_values_that_events_and_responses_use() {
        for (block, expected) in [
            // Only the empty one at the end is left out.
            (
                BLOCK,
                json!({"Event": "Newchannel", "Channel": "PJSIP/1", "Uniqueid": "1.1",
                "ChanVariable": ["A=1: x", "B= 2"], "CallerIDName": ""}),
            ),
            ("X: \r\nX: \r\n\r\n", json!({"X": ""})),
            (
                "X: 1\r\nX: 2\r\nX: 3\r\n\r\n",
                json!({"X": ["1", "2", "3"]}),
            ),
            // Lines that are not a header, and spaces around a name.
            (
                "V: a\r\nhttp://b\r\nV:2\r\n K : v\r\n\r\n",
                json!({"V": "a", "K": "v"}),
            ),
            ("\r\n", json!({})),
        ] {
            let fields = Value::Object(AmiMessage::parse(block).fields());
            assert_eq!(fields, expected, "{block:?}");
        }
    }

    #[test]
    fn test_message_converts_to_an_event() {
        let event = AmiMessage::parse(BLOCK).event().unwrap();
        assert!(matches!(event, AmiEvent::Newchannel(data)
            if data.other["ChanVariable"] == "B= 2" && !data.other.contains_key("AppData")));
        let incomplete = AmiMessage::parse("Event: Hangup\r\nChannel: 1\r\n\r\n").event();
        assert!(matches!(incomplete, Err(AmiError::SerdeJson(_))));
    }

    #[test]
    fn test_message_finds_where_the_value_starts() {
        let message = AmiMessage::parse("Event: E\r\na:b: c: d\r\nx:y\r\nnone\r\n\r\n");
        let headers: Vec<_> = message.headers().skip(1).collect();
        assert_eq!(headers, [("a:b", "c: d")]);
    }

    #[test]
    fn test_message_json_keeps_order_and_repeated_headers() {
        let message = AmiMessage::parse("Event: E\r\nB: 1\r\nA: 2\r\nB: 3\r\n\r\n");
        let json = serde_json::to_value(&message).unwrap();
        assert_eq!(
            json,
            json!([["Event", "E"], ["B", "1"], ["A", "2"], ["B", "3"]])
        );
        let restored: AmiMessage = serde_json::from_value(json).unwrap();
        assert_eq!(restored, message);
    }
}
