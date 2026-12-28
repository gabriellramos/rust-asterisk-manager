//! Entry points for the fuzz targets in `fuzz/`. They panic when a property does
//! not hold. Only compiled by `cargo fuzz`.

use crate::connection::{describe_dropped, parse_ami_protocol_message};
use crate::events::Event;
use crate::{ActionRequest, AmiEvent, AmiMessage, AmiResponse};
use serde::Deserialize;

/// Whatever the server sends must not cause a panic, and an event with a name
/// must be delivered with all its headers, unless it lacks one that its type needs.
pub fn incoming_message(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    complete_message(&text);
    for message in parse_ami_protocol_message(&text).unwrap() {
        let _ = AmiResponse::deserialize(&message);
        match AmiEvent::deserialize(&message) {
            Ok(event) => {
                // Applications store and forward events as JSON.
                let json = serde_json::to_value(&event).unwrap();
                for header in message.as_object().unwrap().keys() {
                    assert!(json.get(header).is_some(), "lost {header:?}");
                }
                let restored = AmiEvent::deserialize(&json).unwrap();
                assert_eq!(serde_json::to_value(restored).unwrap(), json);
            }
            Err(error) => {
                let error = error.to_string();
                describe_dropped(&message, &error);
                let has_name = message.get("Event").is_some_and(|name| name.is_string());
                assert!(!has_name || error.contains("missing field"), "{error}");
            }
        }
    }
}

/// A message has every value of every header that the parser finds, its JSON can be
/// read back, and it converts to the same event.
fn complete_message(text: &str) {
    for block in text.split_inclusive("\r\n\r\n") {
        let message = AmiMessage::parse(block);
        // The types of the events accept anything.
        let _ = Event::from(&message);
        let json = serde_json::to_string(&message).unwrap();
        assert_eq!(serde_json::from_str::<AmiMessage>(&json).unwrap(), message);

        for parsed in parse_ami_protocol_message(block).unwrap() {
            for (name, value) in parsed.as_object().unwrap() {
                let expected = match value {
                    serde_json::Value::Array(values) => values.clone(),
                    value => vec![value.clone()],
                };
                let mut found = message
                    .headers()
                    .filter(|(header, _)| header.trim() == name)
                    .map(|(_, value)| value.trim());
                for value in expected {
                    assert!(found.any(|found| found == value), "lost {name:?}: {value}");
                }
            }
            // The parser drops an empty header only when it is the last line.
            let last = message.headers().last();
            if last.is_some_and(|(_, value)| !value.trim().is_empty()) {
                let json = |event| serde_json::to_value::<AmiEvent>(event).unwrap();
                let expected = AmiEvent::deserialize(parsed).ok().map(json);
                assert_eq!(message.event().ok().map(json), expected);
            }
        }
    }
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
