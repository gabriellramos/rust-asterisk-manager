//! Entry points for the fuzz targets in `fuzz/`. They panic when a property does
//! not hold. Only compiled by `cargo fuzz`.

use crate::connection::describe_dropped;
use crate::events::Event;
use crate::{ActionRequest, AmiEvent, AmiMessage, AmiResponse};
use serde::Deserialize;
use serde_json::{Map, Value};

/// Whatever the server sends must not cause a panic, and an event with a name
/// must be delivered with all its headers, unless it lacks one that its type needs.
pub fn incoming_message(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    for block in text.split_inclusive("\r\n\r\n") {
        let message = AmiMessage::parse(block);
        // The types of the events accept anything.
        let _ = Event::from(&message);
        let json = serde_json::to_string(&message).unwrap();
        assert_eq!(serde_json::from_str::<AmiMessage>(&json).unwrap(), message);

        every_value_is_there(&message, &message.fields());
        let fields = message.fields_of(block);
        AmiResponse::from_fields(fields.clone());
        match AmiEvent::from_fields(fields.clone()) {
            Ok(event) => {
                // Applications store and forward events as JSON.
                let json = serde_json::to_value(&event).unwrap();
                for header in fields.keys() {
                    assert!(json.get(header).is_some(), "lost {header:?}");
                }
                let restored = AmiEvent::deserialize(&json).unwrap();
                assert_eq!(serde_json::to_value(restored).unwrap(), json);
            }
            Err(error) => {
                let error = error.to_string();
                describe_dropped(&message, &error);
                assert!(error.contains("missing field"), "{error}");
            }
        }
    }
}

/// The fields have each value of the message, in order, but for an empty one at the end.
fn every_value_is_there(message: &AmiMessage, fields: &Map<String, Value>) {
    let mut headers: Vec<_> = message.headers().collect();
    if headers
        .last()
        .is_some_and(|(_, value)| value.trim().is_empty())
    {
        headers.pop();
    }
    let mut count = 0;
    for (name, value) in fields {
        let values = match value {
            Value::Array(values) => values.clone(),
            value => vec![value.clone()],
        };
        let expected = headers.iter().filter(|(header, _)| header.trim() == name);
        assert!(expected
            .map(|(_, value)| value.trim())
            .eq(values.iter().map(|v| v.as_str().unwrap())));
        count += values.len();
    }
    assert_eq!(count, headers.len());
}

/// A request is refused, or the server reads exactly the headers that it has.
pub fn outgoing_action(action: String, headers: Vec<(String, String)>) {
    let mut request = ActionRequest::new(action.clone());
    for (name, value) in &headers {
        request = request.header(name, value);
    }
    let Ok((message, action_id)) = request.serialize() else {
        return;
    };

    // Asterisk ends a line at `\n`, and an action at an empty line.
    let mut lines: Vec<&str> = message.split('\n').collect();
    assert_eq!(lines.pop(), Some(""));
    assert_eq!(lines.pop(), Some("\r"));
    let lines: Vec<_> = lines
        .iter()
        .map(|line| line.strip_suffix('\r').expect("line without \\r"))
        .map(|line| line.split_once(": ").expect("line without a header"))
        .collect();
    assert!(lines.iter().all(|(_, value)| !value.contains('\r')));

    let mut expected = vec![("Action", action.as_str())];
    expected.extend(headers.iter().map(|(name, value)| (&**name, &**value)));
    if !headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("ActionID"))
    {
        expected.push(("ActionID", &action_id));
    }
    assert_eq!(lines, expected);
}
