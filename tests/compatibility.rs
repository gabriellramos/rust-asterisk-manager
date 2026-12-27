//! An application written for the first versions of 2.x.
//!
//! It must build and pass with every later 2.x, without changes: see
//! "Compatibility" in `CONTRIBUTING.md`. Only add to this file. If a change
//! breaks something here, it also breaks the applications of our users.
//!
//! `cargo semver-checks` compares the API with the last release. This covers what
//! it cannot see: the serialized format, and the default behavior. It passes with
//! 2.1.4 and later. Before that, some bugs changed what it checks.

use asterisk_manager::resilient::{
    connect_resilient, infinite_events_stream, ResilientMetrics, ResilientOptions,
};
use asterisk_manager::{
    AmiAction, AmiError, AmiEvent, AmiResponse, HangupEventData, Manager, ManagerOptions,
    NewchannelEventData, PeerStatusEventData,
};
use serde_json::json;
use std::collections::HashMap;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio_stream::StreamExt;

fn manager_options(port: u16) -> ManagerOptions {
    ManagerOptions {
        port,
        host: "127.0.0.1".to_string(),
        username: "admin".to_string(),
        password: "test".to_string(),
        events: true,
    }
}

// Without a wildcard, a new variant or field does not build.

fn describe_event(event: AmiEvent) -> String {
    match event {
        AmiEvent::Newchannel(NewchannelEventData {
            channel,
            uniqueid: _,
            channel_state: _,
            channel_state_desc: _,
            caller_id_num: _,
            caller_id_name: _,
            other: _,
        }) => channel,
        AmiEvent::Hangup(HangupEventData {
            channel,
            uniqueid: _,
            cause: _,
            cause_txt: _,
            other: _,
        }) => channel,
        AmiEvent::PeerStatus(PeerStatusEventData {
            peer,
            peer_status: _,
            other: _,
        }) => peer,
        AmiEvent::UnknownEvent {
            event_type,
            fields: _,
        } => event_type,
        AmiEvent::InternalConnectionLost { error } => error,
    }
}

fn describe_error(error: AmiError) -> &'static str {
    match error {
        AmiError::Io(_) => "io",
        AmiError::ParseError(_) => "parse",
        AmiError::SerializeError(_) => "serialize",
        AmiError::SerdeJson(_) => "json",
        AmiError::AuthenticationFailed(_) => "authentication",
        AmiError::ActionFailed { response: _ } => "action",
        AmiError::ConnectionClosed => "closed",
        AmiError::Timeout => "timeout",
        AmiError::LoginRequired => "login",
        AmiError::ChannelError(_) => "channel",
        AmiError::EventStreamLagged(_) => "lagged",
        AmiError::NotConnected => "not connected",
        AmiError::Other(_) => "other",
    }
}

fn describe_action(action: AmiAction) -> &'static str {
    match action {
        AmiAction::Login {
            username: _,
            secret: _,
            events: _,
            action_id: _,
        } => "Login",
        AmiAction::Logoff { action_id: _ } => "Logoff",
        AmiAction::Ping { action_id: _ } => "Ping",
        AmiAction::Command {
            command: _,
            action_id: _,
        } => "Command",
        AmiAction::Custom {
            action: _,
            params: _,
            action_id: _,
        } => "Custom",
    }
}

#[test]
fn events_keep_their_json() {
    for event in [
        json!({"Event": "Newchannel", "Channel": "PJSIP/1", "Uniqueid": "1.1",
            "ChannelState": "0", "ChannelStateDesc": "Down", "CallerIDNum": "100",
            "CallerIDName": "Alice", "Context": "default"}),
        json!({"Event": "Hangup", "Channel": "PJSIP/1", "Uniqueid": "1.1",
            "Cause": "16", "Cause-txt": "Normal Clearing", "Linkedid": "1.1"}),
        json!({"Event": "PeerStatus", "Peer": "PJSIP/100", "PeerStatus": "Reachable",
            "ChannelType": "PJSIP"}),
        json!({"Event": "QueueMemberAdded", "Queue": "sales"}),
    ] {
        let parsed: AmiEvent = serde_json::from_value(event.clone()).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), event);
        assert!(!describe_event(parsed).is_empty());
    }
    let lost = AmiEvent::InternalConnectionLost {
        error: "reason".to_string(),
    };
    assert_eq!(serde_json::to_value(&lost).unwrap()["error"], "reason");
    assert_eq!(describe_event(lost), "reason");
}

#[test]
fn responses_keep_their_json() {
    let response =
        json!({"Response": "Success", "ActionID": "1", "Message": "Done", "Ping": "Pong"});
    let parsed: AmiResponse = serde_json::from_value(response.clone()).unwrap();
    assert_eq!(parsed.response, "Success");
    assert_eq!(parsed.action_id.as_deref(), Some("1"));
    assert_eq!(parsed.message.as_deref(), Some("Done"));
    assert_eq!(parsed.fields["Ping"], "Pong");
    assert_eq!(serde_json::to_value(&parsed).unwrap(), response);
}

#[test]
fn actions_keep_their_json() {
    let action_id = || Some("1".to_string());
    let login = AmiAction::Login {
        username: "admin".to_string(),
        secret: "test".to_string(),
        events: Some("on".to_string()),
        action_id: action_id(),
    };
    let custom = AmiAction::Custom {
        action: "QueueStatus".to_string(),
        params: HashMap::from([("Queue".to_string(), "sales".to_string())]),
        action_id: action_id(),
    };
    let command = AmiAction::Command {
        command: "core show version".to_string(),
        action_id: action_id(),
    };
    for (action, name, expected) in [
        (
            login,
            "Login",
            json!({"Action": "Login", "username": "admin", "secret": "test", "Events": "on", "ActionID": "1"}),
        ),
        (
            command,
            "Command",
            json!({"Action": "Command", "command": "core show version", "ActionID": "1"}),
        ),
        (
            custom,
            "Custom",
            json!({"Action": "Custom", "action": "QueueStatus", "Queue": "sales", "ActionID": "1"}),
        ),
        (
            AmiAction::Ping {
                action_id: action_id(),
            },
            "Ping",
            json!({"Action": "Ping", "ActionID": "1"}),
        ),
        (
            AmiAction::Logoff {
                action_id: action_id(),
            },
            "Logoff",
            json!({"Action": "Logoff", "ActionID": "1"}),
        ),
    ] {
        assert_eq!(serde_json::to_value(&action).unwrap(), expected);
        assert_eq!(describe_action(action), name);
    }
}

#[test]
fn options_keep_their_json() {
    let options = json!({"port": 5038, "host": "127.0.0.1", "username": "admin", "password": "test", "events": true});
    assert_eq!(
        serde_json::to_value(manager_options(5038)).unwrap(),
        options
    );
    let parsed: ManagerOptions = serde_json::from_value(options).unwrap();
    assert_eq!(parsed.password, "test");
}

async fn read_action(server: &mut BufReader<TcpStream>) -> HashMap<String, String> {
    let mut headers = HashMap::new();
    loop {
        let mut line = String::new();
        server.read_line(&mut line).await.unwrap();
        match line.trim_end().split_once(": ") {
            Some((name, value)) => headers.insert(name.to_string(), value.to_string()),
            None => return headers,
        };
    }
}

async fn answer(server: &mut BufReader<TcpStream>, response: &str) -> HashMap<String, String> {
    let action = read_action(server).await;
    let response = format!("{response}\r\nActionID: {}\r\n\r\n", action["ActionID"]);
    server.write_all(response.as_bytes()).await.unwrap();
    action
}

#[tokio::test]
async fn manager_keeps_its_behavior() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (on_received, received) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let mut server = BufReader::new(listener.accept().await.unwrap().0);
        let login = answer(&mut server, "Response: Success").await;
        assert_eq!(login["Action"], "Login");
        assert_eq!(login["Username"], "admin");
        assert_eq!(login["Secret"], "test");
        answer(&mut server, "Response: Error\r\nMessage: No such channel").await;
        let event = "Event: Hangup\r\nChannel: PJSIP/1\r\nUniqueid: 1.1\r\nCause: 16\r\n\r\n";
        server.write_all(event.as_bytes()).await.unwrap();
        // Waits until the application has read the event, and closes the connection.
        received.await.unwrap();
    });

    let mut manager = Manager::new();
    manager
        .connect_and_login(manager_options(port))
        .await
        .unwrap();
    assert!(manager.is_authenticated().await);
    let mut events = manager.all_events_stream().await;

    // An action that the server refuses is `Ok`.
    let hangup = AmiAction::Custom {
        action: "Hangup".to_string(),
        params: HashMap::from([("Channel".to_string(), "none".to_string())]),
        action_id: None,
    };
    let response = manager.send_action(hangup).await.unwrap();
    assert_eq!(response.response, "Error");
    assert_eq!(response.message.as_deref(), Some("No such channel"));

    let event = events.next().await.unwrap().unwrap();
    assert!(matches!(event, AmiEvent::Hangup(data) if data.cause.as_deref() == Some("16")));
    on_received.send(()).unwrap();
    let event = events.next().await.unwrap().unwrap();
    assert!(matches!(event, AmiEvent::InternalConnectionLost { .. }));
    server.await.unwrap();

    let ping = AmiAction::Ping { action_id: None };
    let result = tokio::time::timeout(Duration::from_secs(5), manager.send_action(ping)).await;
    let error = result.unwrap().unwrap_err();
    assert!(["not connected", "closed"].contains(&describe_error(error)));
    manager.disconnect().await.unwrap();
}

#[tokio::test]
async fn resilient_functions_keep_their_behavior() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let options = ResilientOptions {
        manager_options: manager_options(listener.local_addr().unwrap().port()),
        buffer_size: 2048,
        enable_heartbeat: false,
        enable_watchdog: false,
        heartbeat_interval: 30,
        watchdog_interval: 1,
        max_retries: 3,
        metrics: Some(ResilientMetrics::new()),
        cumulative_attempts_counter: None,
    };
    tokio::spawn(async move {
        // The first is for `connect_resilient`, and the others for the stream.
        let mut manager = BufReader::new(listener.accept().await.unwrap().0);
        answer(&mut manager, "Response: Success").await;
        for name in ["First", "Second"] {
            let mut stream = BufReader::new(listener.accept().await.unwrap().0);
            answer(&mut stream, "Response: Success").await;
            tokio::time::sleep(Duration::from_millis(300)).await;
            let event = format!("Event: {name}\r\n\r\n");
            stream.write_all(event.as_bytes()).await.unwrap();
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    });

    let manager = connect_resilient(options.clone()).await.unwrap();
    assert!(manager.is_authenticated().await);

    let mut events = Box::pin(infinite_events_stream(options).await.unwrap());
    let mut names = Vec::new();
    while names.last().map(String::as_str) != Some("Second") {
        let event = tokio::time::timeout(Duration::from_secs(5), events.next()).await;
        names.push(match event.unwrap().unwrap().unwrap() {
            AmiEvent::InternalConnectionLost { .. } => "lost".to_string(),
            event => describe_event(event),
        });
    }
    assert_eq!(names, ["First", "lost", "Second"]);
}
