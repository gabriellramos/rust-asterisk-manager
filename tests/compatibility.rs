//! An application written for the first versions of 2.x.
//!
//! It must build and pass with every later 2.x, without changes: see
//! "Compatibility" in `CONTRIBUTING.md`. Only add to this file. If a change
//! breaks something here, it also breaks the applications of our users. When you
//! change something that applications can see and this does not check, add it first.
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
use tokio_stream::{Stream, StreamExt};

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

/// Applications share these between threads, and store them in boxes that need it.
/// Only has to build.
#[allow(dead_code)]
async fn types_keep_their_auto_traits(options: ResilientOptions, mut manager: Manager) {
    fn shared<T: Send + Sync>(_: &T) {}
    let ping = || AmiAction::Ping { action_id: None };
    shared(&manager.connect_and_login(options.manager_options.clone()));
    shared(&connect_resilient(options.clone()));
    let stream = infinite_events_stream(options.clone());
    shared(&stream);
    shared(&stream.await);
    shared(&manager.send_action(ping()));
    shared(&manager.disconnect());
    shared(&manager.is_authenticated());
    shared(&manager.start_heartbeat());
    shared(&manager.start_heartbeat_with_interval(1));
    shared(&manager.start_watchdog(options.manager_options.clone()));
    let watchdog = manager.start_watchdog_with_interval(options.manager_options.clone(), 1);
    shared(&watchdog);
    drop(watchdog);
    let events = manager.all_events_stream();
    shared(&events);
    shared(&events.await);
    shared(&(options, ping(), manager.clone()));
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
fn events_without_optional_headers_keep_their_json() {
    for (event, expected) in [
        (
            json!({"Event": "Newchannel", "Channel": "PJSIP/1", "Uniqueid": "1.1"}),
            json!({"Event": "Newchannel", "Channel": "PJSIP/1", "Uniqueid": "1.1",
                "ChannelState": null, "ChannelStateDesc": null, "CallerIDNum": null,
                "CallerIDName": null}),
        ),
        (
            json!({"Event": "Hangup", "Channel": "PJSIP/1", "Uniqueid": "1.1"}),
            json!({"Event": "Hangup", "Channel": "PJSIP/1", "Uniqueid": "1.1",
                "Cause": null, "Cause-txt": null}),
        ),
    ] {
        let parsed: AmiEvent = serde_json::from_value(event).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), expected);
    }
    let unnamed: AmiEvent = serde_json::from_value(json!({"Channel": "PJSIP/1"})).unwrap();
    assert_eq!(describe_event(unnamed), "UnknownOrMalformed");
}

#[test]
fn command_responses_keep_their_json() {
    let response = json!({"Response": "Success", "Output": ["line 1", "line 2"]});
    let parsed: AmiResponse = serde_json::from_value(response).unwrap();
    let lines = parsed.command_output.clone().unwrap();
    assert_eq!(lines, ["line 1", "line 2"]);
    assert_eq!(parsed.fields["Output"], "line 2");
    let expected = json!({"Response": "Success", "Output": "line 2",
        "command_output": ["line 1", "line 2"]});
    assert_eq!(serde_json::to_value(&parsed).unwrap(), expected);
}

#[test]
fn resilient_options_keep_their_json_and_defaults() {
    let options = ResilientOptions::default();
    assert!(options.metrics.is_none());
    assert!(options.cumulative_attempts_counter.is_none());
    let admin = "admin";
    let expected = json!({
        "manager_options": {"port": 5038, "host": "127.0.0.1", "username": admin,
            "password": admin, "events": true},
        "buffer_size": 2048,
        "enable_heartbeat": true,
        "enable_watchdog": true,
        "heartbeat_interval": 30,
        "watchdog_interval": 1,
        "max_retries": 3,
    });
    assert_eq!(serde_json::to_value(&options).unwrap(), expected);
    let parsed: ResilientOptions = serde_json::from_value(expected).unwrap();
    assert_eq!(parsed.max_retries, 3);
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

async fn next_event<E: std::fmt::Debug>(
    events: &mut (impl Stream<Item = Result<AmiEvent, E>> + Unpin),
) -> AmiEvent {
    let event = tokio::time::timeout(Duration::from_secs(5), events.next()).await;
    event.expect("no event").expect("stream ended").unwrap()
}

#[tokio::test]
async fn manager_holds_a_thousand_events_for_slow_readers() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut manager = Manager::new();
    let accept = async {
        let mut server = BufReader::new(listener.accept().await.unwrap().0);
        answer(&mut server, "Response: Success").await;
        server
    };
    let (login, mut server) =
        tokio::join!(manager.connect_and_login(manager_options(port)), accept);
    login.unwrap();
    let mut events = manager.all_events_stream().await;
    let mut seen = manager.all_events_stream().await;

    let burst: String = (0..1000).map(|n| format!("Event: {n}\r\n\r\n")).collect();
    server.write_all(burst.as_bytes()).await.unwrap();
    while describe_event(next_event(&mut seen).await) != "999" {}
    for n in 0..1000 {
        assert_eq!(describe_event(next_event(&mut events).await), n.to_string());
    }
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

        let list = read_action(&mut server).await;
        let id = &list["ActionID"];
        let response = format!(
            "Response: Success\r\nActionID: {id}\r\nEventList: start\r\n\r\n\
             Event: QueueParams\r\nActionID: {id}\r\nQueue: sales\r\n\r\n\
             Event: QueueStatusComplete\r\nActionID: {id}\r\n\r\n"
        );
        server.write_all(response.as_bytes()).await.unwrap();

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

    // The events of a list come in the response, and also in the stream.
    let list = AmiAction::Custom {
        action: "QueueStatus".to_string(),
        params: HashMap::new(),
        action_id: None,
    };
    let response = manager.send_action(list).await.unwrap();
    let collected = response.fields["CollectedEvents"].as_array().unwrap();
    assert_eq!(collected[0]["Event"], "QueueParams");
    assert_eq!(collected[0]["Queue"], "sales");
    for name in ["QueueParams", "QueueStatusComplete"] {
        assert_eq!(describe_event(next_event(&mut events).await), name);
    }

    // An action that the server refuses is `Ok`.
    let hangup = AmiAction::Custom {
        action: "Hangup".to_string(),
        params: HashMap::from([("Channel".to_string(), "none".to_string())]),
        action_id: None,
    };
    let response = manager.send_action(hangup).await.unwrap();
    assert_eq!(response.response, "Error");
    assert_eq!(response.message.as_deref(), Some("No such channel"));

    let event = next_event(&mut events).await;
    assert!(matches!(event, AmiEvent::Hangup(data) if data.cause.as_deref() == Some("16")));
    on_received.send(()).unwrap();
    let event = next_event(&mut events).await;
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
    let metrics = options.metrics.clone().unwrap();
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
        names.push(match next_event(&mut events).await {
            AmiEvent::InternalConnectionLost { .. } => {
                // The loss is counted before the application knows about it.
                let (attempts, successes, failures, losses, _) = metrics.snapshot();
                assert_eq!((attempts, successes, failures, losses), (0, 0, 0, 1));
                "lost".to_string()
            }
            event => describe_event(event),
        });
    }
    assert_eq!(names, ["First", "lost", "Second"]);
}

/// Applications choose what to log by the target.
struct Targets(std::sync::Mutex<std::collections::BTreeSet<String>>);

static TARGETS: Targets = Targets(std::sync::Mutex::new(std::collections::BTreeSet::new()));

impl log::Log for Targets {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }

    fn log(&self, record: &log::Record) {
        self.0.lock().unwrap().insert(record.target().to_string());
    }

    fn flush(&self) {}
}

#[tokio::test]
async fn log_has_the_same_targets() {
    log::set_logger(&TARGETS).unwrap();
    log::set_max_level(log::LevelFilter::Trace);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let options = ResilientOptions {
        manager_options: manager_options(listener.local_addr().unwrap().port()),
        ..Default::default()
    };
    tokio::spawn(async move {
        // The connection is lost once, so that every task has something to log.
        for _ in 0..2 {
            let mut manager = BufReader::new(listener.accept().await.unwrap().0);
            answer(&mut manager, "Response: Success").await;
            manager.write_all(b"Unknown: 1\r\n\r\n").await.unwrap();
            answer(&mut manager, "Response: Success").await;
        }
    });
    let manager = connect_resilient(options).await.unwrap();
    tokio::time::sleep(Duration::from_millis(2500)).await;
    manager.disconnect().await.unwrap();

    // Not locked during the assertion: if it fails, the tasks that end still log.
    let targets = TARGETS.0.lock().unwrap().clone();
    let ours: Vec<_> = targets
        .iter()
        .filter(|target| target.starts_with("asterisk_manager"))
        .collect();
    assert_eq!(ours, ["asterisk_manager", "asterisk_manager::resilient"]);
}
