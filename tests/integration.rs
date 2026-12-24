//! Integration tests against a real Asterisk server.
//!
//! They are ignored by default because they need the server described in
//! `tests/asterisk/docker-compose.yml`. To run them
//! (`CONTRIBUTING.md` has more options):
//!
//! ```sh
//! docker compose -f tests/asterisk/docker-compose.yml run --rm --build tests
//! ```

use asterisk_manager::{AmiAction, AmiError, AmiEvent, AmiResponse, Manager, ManagerOptions};
use std::collections::HashMap;
use std::time::Duration;
use tokio::time::timeout;
use tokio_stream::{Stream, StreamExt};

const EVENT_TIMEOUT: Duration = Duration::from_secs(15);

fn options() -> ManagerOptions {
    let port = std::env::var("AMI_TEST_PORT").unwrap_or_else(|_| "5038".to_string());
    ManagerOptions {
        host: std::env::var("AMI_TEST_HOST").unwrap_or_else(|_| "127.0.0.1".to_string()),
        port: port.parse().expect("AMI_TEST_PORT must be a port number"),
        username: "test".to_string(),
        password: "test-secret".to_string(),
        events: true,
    }
}

async fn connect() -> Manager {
    let mut manager = Manager::new();
    manager
        .connect_and_login(options())
        .await
        .expect("login failed: is the test Asterisk server running?");
    manager
}

fn custom(action: &str, params: &[(&str, &str)]) -> AmiAction {
    AmiAction::Custom {
        action: action.to_string(),
        params: params
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect::<HashMap<_, _>>(),
        action_id: None,
    }
}

fn unique_id() -> String {
    format!("it-{}", uuid::Uuid::new_v4())
}

/// Originates a call to `channel` with `id` as the ActionID and as the channel's unique ID,
/// so that tests running in parallel can tell their calls apart.
async fn originate(manager: &Manager, channel: &str, id: &str) -> AmiResponse {
    let mut action = custom(
        "Originate",
        &[
            ("Channel", channel),
            ("Application", "Wait"),
            ("Data", "3"),
            ("Async", "true"),
            ("ChannelId", id),
        ],
    );
    if let AmiAction::Custom { action_id, .. } = &mut action {
        *action_id = Some(id.to_string());
    }
    manager.send_action(action).await.unwrap()
}

/// Returns the first value that `select` extracts from the event stream.
async fn wait_for<T, E: std::fmt::Debug>(
    events: &mut (impl Stream<Item = Result<AmiEvent, E>> + Unpin),
    mut select: impl FnMut(&AmiEvent) -> Option<T>,
) -> T {
    timeout(EVENT_TIMEOUT, async {
        loop {
            let event = events.next().await.expect("stream ended").expect("lagged");
            if let Some(value) = select(&event) {
                return value;
            }
        }
    })
    .await
    .expect("expected event did not arrive")
}

fn unknown<'a>(event: &'a AmiEvent, name: &str) -> Option<&'a HashMap<String, String>> {
    match event {
        AmiEvent::UnknownEvent { event_type, fields } if event_type == name => Some(fields),
        _ => None,
    }
}

fn collected_event_types(response: &AmiResponse) -> Vec<String> {
    response.fields["CollectedEvents"]
        .as_array()
        .expect("CollectedEvents must be an array")
        .iter()
        .map(|event| event["Event"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn login_succeeds_with_valid_credentials() {
    let manager = connect().await;
    assert!(manager.is_authenticated().await);
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn login_fails_with_wrong_password() {
    let mut manager = Manager::new();
    let result = manager
        .connect_and_login(ManagerOptions {
            password: "wrong".to_string(),
            ..options()
        })
        .await;
    assert!(
        matches!(result, Err(AmiError::AuthenticationFailed(_))),
        "unexpected result: {result:?}"
    );
    assert!(!manager.is_authenticated().await);
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn ping_is_answered() {
    let response = connect()
        .await
        .send_action(AmiAction::Ping { action_id: None })
        .await
        .unwrap();
    assert_eq!(response.response, "Success");
    assert_eq!(response.fields["Ping"], "Pong");
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn command_returns_every_output_line() {
    let response = connect()
        .await
        .send_action(AmiAction::Command {
            command: "dialplan show ami-test".to_string(),
            action_id: None,
        })
        .await
        .unwrap();
    let output = response.command_output.expect("missing command output");
    for expected in ["Answer()", "Wait(3)", "Hangup(17)"] {
        assert!(
            output.iter().any(|line| line.contains(expected)),
            "{expected} not found in {output:#?}"
        );
    }
}

/// Documents the 2.x behavior: a refused action is `Ok`, so callers must check
/// the `response` field.
#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn refused_action_is_returned_as_ok_with_error_response() {
    let response = connect()
        .await
        .send_action(custom("NoSuchAction", &[]))
        .await
        .unwrap();
    assert_eq!(response.response, "Error");
    assert!(response.message.is_some());
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn queue_status_collects_the_event_list() {
    let response = connect()
        .await
        .send_action(custom("QueueStatus", &[("Queue", "ami-test-queue")]))
        .await
        .unwrap();
    assert_eq!(
        collected_event_types(&response),
        ["QueueParams", "QueueMember"]
    );
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn core_show_channels_lists_an_active_call() {
    let manager = connect().await;
    let mut events = manager.all_events_stream().await;
    let id = &unique_id();
    originate(&manager, "Local/answer@ami-test/n", id).await;
    wait_for(&mut events, |event| {
        unknown(event, "OriginateResponse").filter(|fields| fields["ActionID"] == *id)?;
        Some(())
    })
    .await;

    let response = manager
        .send_action(custom("CoreShowChannels", &[]))
        .await
        .unwrap();
    let channels = response.fields["CollectedEvents"].as_array().unwrap();
    assert!(
        channels.iter().any(|channel| channel["Uniqueid"] == **id),
        "call not listed in {channels:#?}"
    );
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn answered_call_emits_typed_events_and_originate_response() {
    let manager = connect().await;
    // One stream per event, because Asterisk does not guarantee their order: under
    // load, OriginateResponse can arrive before Newchannel.
    let mut new_channels = manager.all_events_stream().await;
    let mut responses = manager.all_events_stream().await;
    let mut hangups = manager.all_events_stream().await;
    let id = &unique_id();
    assert_eq!(
        originate(&manager, "Local/answer@ami-test/n", id)
            .await
            .response,
        "Success"
    );

    let channel = wait_for(&mut new_channels, |event| match event {
        AmiEvent::Newchannel(data) if data.uniqueid == *id => Some(data.clone()),
        _ => None,
    })
    .await;
    assert!(channel.channel.starts_with("Local/answer@ami-test"));
    // Sent once per variable in `channelvars`: the last one is kept.
    assert_eq!(channel.other["ChanVariable"], "BAR=");

    let response = wait_for(&mut responses, |event| {
        unknown(event, "OriginateResponse")
            .filter(|fields| fields["ActionID"] == *id)
            .map(|fields| fields["Response"].clone())
    })
    .await;
    assert_eq!(response, "Success");

    let cause = wait_for(&mut hangups, |event| match event {
        AmiEvent::Hangup(data) if data.uniqueid == *id => Some(data.cause.clone()),
        _ => None,
    })
    .await;
    assert!(cause.is_some());
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn originate_sets_every_repeated_variable() {
    let manager = connect().await;
    let mut events = manager.all_events_stream().await;
    let id = &unique_id();
    let response = manager
        .send_action_with_headers(
            "Originate",
            [
                ("Channel", "Local/answer@ami-test/n"),
                ("Application", "Wait"),
                ("Data", "1"),
                ("Async", "true"),
                ("ChannelId", id),
                ("Variable", "FIRST=456"),
                ("Variable", "SECOND=a=b: c"),
            ],
        )
        .await
        .unwrap();
    assert_eq!(response.response, "Success");

    // Asterisk does not set them in the order they were sent.
    let mut missing = HashMap::from([("FIRST", "456"), ("SECOND", "a=b: c")]);
    wait_for(&mut events, |event| {
        if let Some(fields) = unknown(event, "VarSet").filter(|f| f["Uniqueid"] == *id) {
            if missing.get(&*fields["Variable"]) == Some(&&*fields["Value"]) {
                missing.remove(&*fields["Variable"]);
            }
        }
        missing.is_empty().then_some(())
    })
    .await;
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn rejected_call_emits_failed_originate_response() {
    let manager = connect().await;
    let mut events = manager.all_events_stream().await;
    let id = &unique_id();
    originate(&manager, "Local/busy@ami-test/n", id).await;

    let response = wait_for(&mut events, |event| {
        unknown(event, "OriginateResponse")
            .filter(|fields| fields["ActionID"] == *id)
            .map(|fields| fields["Response"].clone())
    })
    .await;
    assert_eq!(response, "Failure");
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn user_event_reaches_other_connections() {
    let sender = connect().await;
    let receiver = connect().await;
    let mut events = receiver.all_events_stream().await;
    sender
        .send_action(custom(
            "UserEvent",
            &[("UserEvent", "IntegrationTest"), ("Payload", "a: b=c, d")],
        ))
        .await
        .unwrap();

    let payload = wait_for(&mut events, |event| {
        unknown(event, "UserEvent")
            .filter(|fields| fields["UserEvent"] == "IntegrationTest")
            .map(|fields| fields["Payload"].clone())
    })
    .await;
    assert_eq!(payload, "a: b=c, d");
}

// The tests below use the SIP phones played by SIPp: see `docker-compose.yml`.

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn sip_phone_answers_a_call() {
    let manager = connect().await;
    let mut events = manager.all_events_stream().await;
    let id = &unique_id();
    originate(&manager, "PJSIP/sipp-answer", id).await;

    let response = wait_for(&mut events, |event| {
        unknown(event, "OriginateResponse")
            .filter(|fields| fields["ActionID"] == *id)
            .map(|fields| fields["Response"].clone())
    })
    .await;
    assert_eq!(response, "Success");
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn busy_sip_phone_is_reported_in_the_hangup_cause() {
    let manager = connect().await;
    let mut responses = manager.all_events_stream().await;
    let mut hangups = manager.all_events_stream().await;
    let id = &unique_id();
    originate(&manager, "PJSIP/sipp-busy", id).await;

    let hangup = wait_for(&mut hangups, |event| match event {
        AmiEvent::Hangup(data) if data.uniqueid == *id => Some(data.clone()),
        _ => None,
    })
    .await;
    assert_eq!(hangup.cause.as_deref(), Some("17"));
    assert_eq!(hangup.cause_txt.as_deref(), Some("User busy"));

    let response = wait_for(&mut responses, |event| {
        unknown(event, "OriginateResponse")
            .filter(|fields| fields["ActionID"] == *id)
            .map(|fields| fields["Response"].clone())
    })
    .await;
    assert_eq!(response, "Failure");
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn sip_phone_registration_emits_peer_and_contact_status() {
    let manager = connect().await;
    let mut peers = manager.all_events_stream().await;
    let mut contacts = manager.all_events_stream().await;

    // The phone registers and unregisters, over and over.
    for expected in ["Reachable", "Unreachable"] {
        wait_for(&mut peers, |event| match event {
            AmiEvent::PeerStatus(data) => {
                (data.peer == "PJSIP/sipp-register" && data.peer_status == expected).then_some(())
            }
            _ => None,
        })
        .await;
    }
    wait_for(&mut contacts, |event| {
        unknown(event, "ContactStatus")
            .filter(|fields| fields["AOR"] == "sipp-register")
            .filter(|fields| fields["ContactStatus"] == "Removed")
            .map(|_| ())
    })
    .await;
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn incoming_sip_call_emits_channel_digit_and_hangup() {
    let manager = connect().await;
    let mut new_channels = manager.all_events_stream().await;
    let mut digits = manager.all_events_stream().await;
    let mut hangups = manager.all_events_stream().await;

    let call = wait_for(&mut new_channels, |event| match event {
        AmiEvent::Newchannel(data) if data.channel.starts_with("PJSIP/sipp-call-") => {
            Some(data.uniqueid.clone())
        }
        _ => None,
    })
    .await;
    let digit = wait_for(&mut digits, |event| {
        unknown(event, "DTMFEnd")
            .filter(|fields| fields["Uniqueid"] == call)
            .map(|fields| fields["Digit"].clone())
    })
    .await;
    assert_eq!(digit, "5");
    wait_for(&mut hangups, |event| match event {
        AmiEvent::Hangup(data) if data.uniqueid == call => Some(()),
        _ => None,
    })
    .await;
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn pjsip_show_endpoints_lists_every_endpoint() {
    let response = connect()
        .await
        .send_action(custom("PJSIPShowEndpoints", &[]))
        .await
        .unwrap();
    let mut endpoints: Vec<&str> = response.fields["CollectedEvents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["ObjectName"].as_str().unwrap())
        .collect();
    endpoints.sort_unstable();
    assert_eq!(
        endpoints,
        ["sipp-answer", "sipp-busy", "sipp-call", "sipp-register"]
    );
}
