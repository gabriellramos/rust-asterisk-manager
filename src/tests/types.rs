use super::*;

#[test]
fn test_serialize_login_action() {
    let action = AmiAction::Login {
        username: "user".to_string(),
        secret: "pass".to_string(),
        events: Some("on".to_string()),
        action_id: Some("abc123".to_string()),
    };
    let s = serialize_ami_action(&action).unwrap();
    assert!(s.contains("Action: Login"));
    assert!(s.contains("Username: user"));
    assert!(s.contains("Secret: pass"));
    assert!(s.contains("Events: on"));
    assert!(s.contains("ActionID: abc123"));
    assert!(s.ends_with("\r\n\r\n"));
}

#[test]
fn test_serialize_command_action() {
    let action = AmiAction::Command {
        command: "sip show peers".to_string(),
        action_id: None,
    };
    let s = serialize_ami_action(&action).unwrap();
    assert!(s.contains("Action: Command"));
    assert!(s.contains("Command: sip show peers"));
}

#[test]
fn test_deserialize_ami_response() {
    let raw = "Response: Success\r\nActionID: 123\r\nMessage: Authentication accepted\r\n\r\n";
    let parsed = parse_ami_protocol_message(raw).unwrap();
    let resp: AmiResponse = serde_json::from_value(parsed[0].clone()).unwrap();
    assert_eq!(resp.response, "Success");
    assert_eq!(resp.action_id.as_deref(), Some("123"));
    assert_eq!(resp.message.as_deref(), Some("Authentication accepted"));
}

#[test]
fn test_parse_command_response_multi_output() {
    let raw = "Response: Success\r\nActionID: cmd-1\r\nOutput: Context:  demo\r\nOutput:   => 1.   NoOp(Test)\r\nOutput:   => 2.   Goto(default,s,1)\r\nOutput: -= 2 extensions (2 priorities) in 1 context. =-\r\n\r\n";
    let parsed = parse_ami_protocol_message(raw).unwrap();
    assert_eq!(parsed.len(), 1);

    let resp: AmiResponse = serde_json::from_value(parsed[0].clone()).unwrap();
    assert_eq!(resp.response, "Success");
    assert_eq!(resp.action_id.as_deref(), Some("cmd-1"));
    assert!(resp.command_output.is_some());

    let output = resp.command_output.unwrap();
    assert_eq!(output.len(), 4);
    assert_eq!(output[0], "Context:  demo");
    assert_eq!(output[1], "=> 1.   NoOp(Test)");
    assert_eq!(output[2], "=> 2.   Goto(default,s,1)");
    assert_eq!(output[3], "-= 2 extensions (2 priorities) in 1 context. =-");
}

#[test]
fn test_parse_command_response_single_output() {
    let raw = "Response: Success\r\nActionID: cmd-2\r\nOutput: Channel\r\n\r\n";
    let parsed = parse_ami_protocol_message(raw).unwrap();
    let resp: AmiResponse = serde_json::from_value(parsed[0].clone()).unwrap();

    let output = resp.command_output.unwrap();
    assert_eq!(output.len(), 1);
    assert_eq!(output[0], "Channel");
}

#[test]
fn test_fields_output_backwards_compat() {
    let raw = "Response: Success\r\nActionID: cmd-3\r\nOutput: Line 1\r\nOutput: Line 2\r\nOutput: Line 3\r\n\r\n";
    let parsed = parse_ami_protocol_message(raw).unwrap();
    let resp: AmiResponse = serde_json::from_value(parsed[0].clone()).unwrap();

    // command_output has all lines
    assert_eq!(resp.command_output.as_ref().unwrap().len(), 3);

    // fields["Output"] has the LAST line as String (backwards compat)
    let output_field = resp.fields.get("Output").unwrap();
    assert!(output_field.is_string());
    assert_eq!(output_field.as_str().unwrap(), "Line 3");
}

#[test]
fn test_deserialize_newchannel_event() {
    let raw = "Event: Newchannel\r\nChannel: SIP/100-00000001\r\nUniqueid: 1234\r\nChannelState: 4\r\nChannelStateDesc: Ring\r\nCallerIDNum: 100\r\nCallerIDName: Alice\r\n\r\n";
    let parsed = parse_ami_protocol_message(raw).unwrap();
    let event: AmiEvent = serde_json::from_value(parsed[0].clone()).unwrap();
    match event {
        AmiEvent::Newchannel(data) => {
            assert_eq!(data.channel, "SIP/100-00000001");
            assert_eq!(data.uniqueid, "1234");
            assert_eq!(data.channel_state.as_deref(), Some("4"));
            assert_eq!(data.channel_state_desc.as_deref(), Some("Ring"));
            assert_eq!(data.caller_id_num.as_deref(), Some("100"));
            assert_eq!(data.caller_id_name.as_deref(), Some("Alice"));
        }
        _ => panic!("Expected AmiEvent::Newchannel"),
    }
}

#[test]
fn test_deserialize_hangup_event() {
    let raw = "Event: Hangup\r\nChannel: SIP/100-00000001\r\nUniqueid: 1234\r\nCause: 16\r\nCause-txt: Normal Clearing\r\n\r\n";
    let parsed = parse_ami_protocol_message(raw).unwrap();
    let event: AmiEvent = serde_json::from_value(parsed[0].clone()).unwrap();
    match event {
        AmiEvent::Hangup(data) => {
            assert_eq!(data.channel, "SIP/100-00000001");
            assert_eq!(data.uniqueid, "1234");
            assert_eq!(data.cause.as_deref(), Some("16"));
            assert_eq!(data.cause_txt.as_deref(), Some("Normal Clearing"));
        }
        _ => panic!("Expected AmiEvent::Hangup"),
    }
}

#[test]
fn test_deserialize_peerstatus_event() {
    let raw = "Event: PeerStatus\r\nPeer: SIP/100\r\nPeerStatus: Registered\r\n\r\n";
    let parsed = parse_ami_protocol_message(raw).unwrap();
    let event: AmiEvent = serde_json::from_value(parsed[0].clone()).unwrap();
    match event {
        AmiEvent::PeerStatus(data) => {
            assert_eq!(data.peer, "SIP/100");
            assert_eq!(data.peer_status, "Registered");
        }
        _ => panic!("Expected AmiEvent::PeerStatus"),
    }
}

#[test]
fn test_deserialize_unknown_event() {
    let raw = "Event: FooBar\r\nSomeField: Value\r\n\r\n";
    let parsed = parse_ami_protocol_message(raw).unwrap();
    let event: AmiEvent = serde_json::from_value(parsed[0].clone()).unwrap();
    match event {
        AmiEvent::UnknownEvent { event_type, fields } => {
            assert_eq!(event_type, "FooBar");
            assert_eq!(fields.get("SomeField").map(|s| s.as_str()), Some("Value"));
        }
        _ => panic!("Expected AmiEvent::UnknownEvent"),
    }
}

#[tokio::test]
async fn test_manager_options_clone() {
    let opts = ManagerOptions {
        port: 5038,
        host: "localhost".to_string(),
        username: "admin".to_string(),
        password: "pwd".to_string(),
        events: true,
    };
    let opts2 = opts.clone();
    assert_eq!(opts.port, opts2.port);
    assert_eq!(opts.host, opts2.host);
    assert_eq!(opts.username, opts2.username);
    assert_eq!(opts.password, opts2.password);
    assert_eq!(opts.events, opts2.events);
}

#[tokio::test]
async fn test_manager_options_default() {
    let opts = ManagerOptions {
        port: 5038,
        host: "localhost".to_string(),
        username: "admin".to_string(),
        password: "pwd".to_string(),
        events: true,
    };
    assert!(opts.events);
}

#[test]
fn test_unknown_event_serialization_roundtrip() {
    // Test that UnknownEvent can be serialized and deserialized without data loss
    let mut fields = HashMap::new();
    fields.insert("Event".to_string(), "ContactStatus".to_string());
    fields.insert("AOR".to_string(), "1000021005".to_string());
    fields.insert("ContactStatus".to_string(), "Removed".to_string());

    let original = AmiEvent::UnknownEvent {
        event_type: "ContactStatus".to_string(),
        fields: fields.clone(),
    };

    // Serialize to JSON
    let json = serde_json::to_string(&original).unwrap();

    // Deserialize back
    let deserialized: AmiEvent = serde_json::from_str(&json).unwrap();

    // Verify it's still UnknownEvent with correct event_type
    match deserialized {
        AmiEvent::UnknownEvent {
            event_type,
            fields: deserialized_fields,
        } => {
            assert_eq!(
                event_type, "ContactStatus",
                "Event type should be preserved"
            );
            assert_eq!(
                deserialized_fields.get("AOR").map(|s| s.as_str()),
                Some("1000021005"),
                "Fields should be preserved"
            );
            assert_eq!(
                deserialized_fields.get("ContactStatus").map(|s| s.as_str()),
                Some("Removed"),
                "Fields should be preserved"
            );
        }
        _ => panic!(
            "Expected AmiEvent::UnknownEvent after deserialization, got {:?}",
            deserialized
        ),
    }
}

#[test]
fn test_unknown_event_kafka_scenario() {
    // Simulate the exact scenario from the bug report:
    // Library creates UnknownEvent -> Serialize to Kafka -> Deserialize from Kafka

    // 1. Library creates UnknownEvent when receiving an event from Asterisk
    let mut fields = HashMap::new();
    fields.insert("Event".to_string(), "ContactStatus".to_string());
    fields.insert("AOR".to_string(), "1000021005".to_string());
    fields.insert("ContactStatus".to_string(), "Removed".to_string());
    fields.insert(
        "URI".to_string(),
        "sip:1000021005@10.0.0.1:5060".to_string(),
    );

    let original = AmiEvent::UnknownEvent {
        event_type: "ContactStatus".to_string(),
        fields: fields.clone(),
    };

    // 2. Serialize (e.g., to send via Kafka)
    let json = serde_json::to_string(&original).unwrap();

    // 3. Deserialize (e.g., consumer receives from Kafka)
    let deserialized: AmiEvent = serde_json::from_str(&json).unwrap();

    // 4. Verify all data is preserved
    match deserialized {
        AmiEvent::UnknownEvent {
            event_type,
            fields: deserialized_fields,
        } => {
            assert_eq!(event_type, "ContactStatus");
            assert_eq!(
                deserialized_fields.get("AOR"),
                Some(&"1000021005".to_string())
            );
            assert_eq!(
                deserialized_fields.get("ContactStatus"),
                Some(&"Removed".to_string())
            );
            assert_eq!(
                deserialized_fields.get("URI"),
                Some(&"sip:1000021005@10.0.0.1:5060".to_string())
            );
            // The Event field should also be preserved in fields
            assert_eq!(
                deserialized_fields.get("Event"),
                Some(&"ContactStatus".to_string())
            );
        }
        _ => panic!(
            "Expected UnknownEvent with ContactStatus, got {:?}",
            deserialized
        ),
    }
}

#[test]
fn test_debug_output_does_not_have_the_password() {
    let options = ManagerOptions {
        port: 5038,
        host: "pbx".to_string(),
        username: "admin".to_string(),
        password: "test".to_string(),
        events: true,
    };
    let output = format!("{options:?}");
    assert!(output.contains("admin"), "{output}");
    assert!(!output.contains("test"), "{output}");
}

#[test]
fn test_debug_output_of_a_login_does_not_have_the_password() {
    let login = AmiAction::Login {
        username: "admin".to_string(),
        secret: "test".to_string(),
        events: None,
        action_id: None,
    };
    let request = ActionRequest::from(login.clone());
    for output in [format!("{login:?}"), format!("{request:?}")] {
        assert!(output.contains("admin"), "{output}");
        assert!(!output.contains("test"), "{output}");
    }
    let ping = AmiAction::Ping { action_id: None };
    assert_eq!(format!("{ping:?}"), "Ping { action_id: None }");
}

#[test]
fn test_unknown_event_has_its_name_once_in_json() {
    let block = "Event: FullyBooted\r\nStatus: ok\r\n\r\n";
    let event = AmiMessage::parse(block).event().unwrap();
    let json = serde_json::to_string(&event).unwrap();
    assert_eq!(json.matches("\"Event\"").count(), 1, "{json}");
    // It is still in the fields, and converts back to the same event.
    let restored: AmiEvent = serde_json::from_str(&json).unwrap();
    for event in [event, restored] {
        let AmiEvent::UnknownEvent { event_type, fields } = event else {
            panic!("known event");
        };
        assert_eq!(event_type, "FullyBooted");
        assert_eq!(fields["Event"], "FullyBooted");
        assert_eq!(fields["Status"], "ok");
    }
}

#[test]
fn test_debug_of_a_custom_action_hides_the_secrets() {
    let action = AmiAction::Custom {
        action: "Login".to_string(),
        params: HashMap::from([
            ("secret".to_string(), "test-value".to_string()),
            ("Username".to_string(), "ana".to_string()),
        ]),
        action_id: None,
    };
    let debug = format!("{action:?}");
    assert!(!debug.contains("test-value"), "{debug}");
    assert!(debug.contains("ana"), "{debug}");
}
