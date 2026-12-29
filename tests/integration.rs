//! Integration tests against a real Asterisk server.
//!
//! They are ignored by default because they need the server described in
//! `tests/asterisk/docker-compose.yml`. To run them
//! (`CONTRIBUTING.md` has more options):
//!
//! ```sh
//! docker compose -f tests/asterisk/docker-compose.yml run --rm --build tests
//! ```

use asterisk_manager::actions::{Originate, QueueAdd, QueuePenalty, QueueRemove};
use asterisk_manager::resilient::{
    connect_resilient, connect_resilient_with_backoff, infinite_events_stream,
    infinite_events_stream_with_backoff, Backoff, ResilientBuilder, ResilientMetrics,
    ResilientOptions,
};
use asterisk_manager::{
    ActionRequest, AmiAction, AmiError, AmiEvent, AmiMessage, AmiResponse, EventFilter, Manager,
    ManagerOptions, SendError, Tenant, Update,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::watch;
use tokio::time::{sleep, timeout};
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

/// Every connection receives the events of all the tests, and a slow machine reads behind the
/// server for a moment. The tests of a loss have their own buffer.
async fn connect() -> Manager {
    let mut manager = Manager::new_with_buffer(16_384);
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

/// The server answered that it does not do it.
#[track_caller]
fn assert_refused<T: std::fmt::Debug>(result: Result<T, SendError>) {
    assert!(matches!(result, Err(SendError::Refused(_))), "{result:?}");
}

/// Returns the first value that `select` extracts from the event stream.
async fn wait_for<T, E: std::fmt::Debug>(
    events: &mut (impl Stream<Item = Result<AmiEvent, E>> + Unpin),
    mut select: impl FnMut(&AmiEvent) -> Option<T>,
) -> T {
    let mut seen = Vec::new();
    let search = async {
        loop {
            let event = events.next().await.expect("stream ended").expect("lagged");
            if let Some(value) = select(&event) {
                return value;
            }
            seen.push(event);
        }
    };
    match timeout(EVENT_TIMEOUT, search).await {
        Ok(value) => value,
        Err(_) => panic!("expected event did not arrive, only these: {seen:#?}"),
    }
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
#[ignore = "needs an Asterisk server"]
async fn md5_login_is_accepted_only_with_the_right_password() {
    let mut manager = Manager::new().with_md5_login();
    manager.connect_and_login(options()).await.unwrap();
    manager.send(ActionRequest::new("Ping")).await.unwrap();

    let mut wrong = options();
    wrong.password = "wrong".to_string();
    let refused = manager.connect_and_login(wrong).await;
    assert!(
        matches!(refused, Err(AmiError::AuthenticationFailed(_))),
        "unexpected result: {refused:?}"
    );
}

#[tokio::test]
#[ignore = "needs an Asterisk server"]
async fn md5_login_is_used_to_reconnect() {
    let proxy = Proxy::start().await;
    let builder = ResilientBuilder::new(proxy.resilient_options())
        .md5_login()
        .event_filter(EventFilter::only(["UserEvent"]))
        .backoff(short_backoff());
    let (manager, mut updates) = builder.connect_with_messages().await.unwrap();
    for _ in 0..2 {
        let connected = async { while updates.next().await != Some(Update::Connected) {} };
        let result = timeout(RECOVERY_TIMEOUT, connected).await;
        result.expect("did not connect");
        manager.send(ActionRequest::new("Ping")).await.unwrap();
        proxy.set(Network::Down);
        sleep(Duration::from_millis(300)).await;
        proxy.set(Network::Up);
    }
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

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn refused_action_is_an_error_only_in_send() {
    let manager = connect().await;
    let action = custom("Hangup", &[("Channel", "PJSIP/no-such-channel")]);

    let response = manager.send_action(action.clone()).await.unwrap();
    assert_eq!(response.response, "Error");
    let reason = response.message.unwrap();

    match manager.send(action).await {
        Err(SendError::Refused(response)) => assert_eq!(response.message, Some(reason)),
        result => panic!("unexpected result: {result:?}"),
    }
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn value_cannot_smuggle_a_second_action() {
    let manager = connect().await;
    let mut events = manager.all_events_stream().await;
    let name = unique_id();
    let result = manager
        .send_action(custom(
            "Ping",
            &[(
                "Note",
                &format!("x\r\n\r\nAction: UserEvent\r\nUserEvent: {name}"),
            )],
        ))
        .await;
    assert!(
        matches!(result, Err(AmiError::SerializeError(_))),
        "unexpected result: {result:?}"
    );

    // The server handles actions in order, so a smuggled one would come first.
    let last = unique_id();
    manager
        .send_action(custom("UserEvent", &[("UserEvent", &last)]))
        .await
        .unwrap();
    let first_seen = wait_for(&mut events, |event| {
        unknown(event, "UserEvent")
            .map(|fields| fields["UserEvent"].clone())
            .filter(|seen| *seen == name || *seen == last)
    })
    .await;
    assert_eq!(first_seen, last);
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
        .send(
            ActionRequest::new("Originate")
                .header("Channel", "Local/answer@ami-test/n")
                .header("Application", "Wait")
                .header("Data", "1")
                .header("Async", "true")
                .header("ChannelId", id)
                .header("Variable", "FIRST=456")
                .header("Variable", "SECOND=a=b: c"),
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

/// The phone rang, so `Refused` does not mean that nothing happened.
#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn call_that_fails_without_async_is_refused() {
    let manager = connect().await;
    let mut events = manager.all_events_stream().await;
    let id = &unique_id();
    let result = manager
        .send(
            ActionRequest::new("Originate")
                .header("Channel", "PJSIP/sipp-busy")
                .header("Application", "Wait")
                .header("Data", "1")
                .header("ChannelId", id),
        )
        .await;
    assert!(
        matches!(result, Err(SendError::Refused(_))),
        "unexpected result: {result:?}"
    );
    wait_for(&mut events, |event| match event {
        AmiEvent::Hangup(data) if data.uniqueid == *id => data.cause.clone(),
        _ => None,
    })
    .await;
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
        [
            "acme-100",
            "beta-100",
            "provider",
            "shared-line",
            "sipp-answer",
            "sipp-busy",
            "sipp-call",
            "sipp-register",
            "sipp-transfer",
            "trunk-a",
            "trunk-b",
            "two-aors"
        ]
    );
}

// The tests below use the queues in `queues.conf`, one for each test.

/// Waits for the first event of each type for the caller, in any order.
async fn caller_events<E: std::fmt::Debug>(
    events: &mut (impl Stream<Item = Result<AmiEvent, E>> + Unpin),
    caller: &str,
    types: &[&str],
) -> HashMap<String, HashMap<String, String>> {
    let mut found = HashMap::new();
    wait_for(events, |event| {
        if let AmiEvent::UnknownEvent { event_type, fields } = event {
            // `AgentComplete` does not have the channels that no longer exist: the
            // one of the caller, or both. Each queue here has only one call at a time.
            let agent: Option<&HashMap<String, String>> = found.get("AgentConnect");
            let same = |name| agent.is_some_and(|agent| agent.get(name) == fields.get(name));
            let is_same_call = match (fields.get("Uniqueid"), fields.get("DestUniqueid")) {
                (Some(id), _) => id == caller,
                (None, Some(_)) => same("DestUniqueid"),
                (None, None) => event_type == "AgentComplete" && same("Queue"),
            };
            if is_same_call && types.contains(&event_type.as_str()) {
                found
                    .entry(event_type.clone())
                    .or_insert_with(|| fields.clone());
            }
        }
        (found.len() == types.len()).then_some(())
    })
    .await;
    found
}

/// Puts a caller in the queue for three seconds, and returns its unique ID.
async fn call_queue(manager: &Manager, queue: &str) -> String {
    let id = unique_id();
    originate(manager, &format!("Local/queue-{queue}@ami-test/n"), &id).await;
    // The half of the Local channel that runs the dialplan.
    format!("{id};2")
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn queue_member_is_added_paused_and_removed() {
    let manager = connect().await;
    let mut events = manager.all_events_stream().await;
    let member = &format!("Local/{}@ami-test", unique_id());
    let request = |action: &str| {
        ActionRequest::new(action)
            .header("Queue", "members")
            .header("Interface", member)
    };
    let steps = [
        (request("QueueAdd"), "QueueMemberAdded", "0", ""),
        (
            request("QueuePause")
                .header("Paused", "true")
                .header("Reason", "lunch: back at 1"),
            "QueueMemberPause",
            "1",
            "lunch: back at 1",
        ),
        (
            request("QueuePause").header("Paused", "false"),
            "QueueMemberPause",
            "0",
            "",
        ),
        (request("QueueRemove"), "QueueMemberRemoved", "0", ""),
    ];
    for (request, event_type, paused, reason) in steps {
        manager.send(request).await.unwrap();
        let fields = wait_for(&mut events, |event| {
            unknown(event, event_type)
                .filter(|fields| fields["Interface"] == *member)
                .cloned()
        })
        .await;
        assert_eq!(fields["Queue"], "members");
        assert_eq!(fields["Paused"], paused, "after {event_type}");
        assert_eq!(fields["PausedReason"], reason, "after {event_type}");
    }
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn queue_status_shows_that_a_member_is_paused() {
    let manager = connect().await;
    let member = &format!("Local/{}@ami-test", unique_id());
    let request = |action: &str| {
        ActionRequest::new(action)
            .header("Queue", "members")
            .header("Interface", member)
            .header("Paused", "true")
    };
    manager.send(request("QueueAdd")).await.unwrap();

    let status = ActionRequest::new("QueueStatus")
        .header("Queue", "members")
        .header("Member", member);
    let response = manager.send(status).await.unwrap();
    manager.send(request("QueueRemove")).await.unwrap();

    let events = response.fields["CollectedEvents"].as_array().unwrap();
    let paused: Vec<_> = events
        .iter()
        .filter(|event| event["Event"] == "QueueMember")
        .map(|event| (&event["Location"], &event["Paused"]))
        .collect();
    assert_eq!(paused, [(&member.as_str().into(), &"1".into())]);
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn queue_refuses_unknown_members_and_queues() {
    let manager = connect().await;
    for (action, queue) in [("QueuePause", "members"), ("QueueAdd", "no-such-queue")] {
        let request = ActionRequest::new(action)
            .header("Queue", queue)
            .header("Interface", "Local/nobody@ami-test")
            .header("Paused", "true");
        let result = manager.send(request).await;
        assert!(
            matches!(result, Err(SendError::Refused(_))),
            "unexpected result for {action}: {result:?}"
        );
    }
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn queue_caller_is_connected_to_an_agent() {
    let manager = connect().await;
    let mut events = manager.all_events_stream().await;
    let caller = call_queue(&manager, "answered").await;

    let types = [
        "QueueCallerJoin",
        "AgentCalled",
        "AgentConnect",
        "QueueCallerLeave",
        "AgentComplete",
    ];
    let events = caller_events(&mut events, &caller, &types).await;
    assert_eq!(events["AgentConnect"]["Interface"], "PJSIP/sipp-answer");
    // The caller hung up.
    assert_eq!(events["AgentComplete"]["Reason"], "caller");
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn queue_reports_an_agent_that_does_not_answer() {
    let manager = connect().await;
    let mut events = manager.all_events_stream().await;
    let caller = call_queue(&manager, "unanswered").await;

    let types = ["AgentCalled", "AgentRingNoAnswer", "QueueCallerAbandon"];
    let events = caller_events(&mut events, &caller, &types).await;
    let ring_time: u32 = events["AgentRingNoAnswer"]["RingTime"].parse().unwrap();
    assert!(ring_time >= 900, "rang for {ring_time} ms");
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn queue_reports_a_caller_that_gives_up() {
    let manager = connect().await;
    let mut events = manager.all_events_stream().await;
    let caller = call_queue(&manager, "abandoned").await;

    let types = ["QueueCallerJoin", "QueueCallerAbandon", "QueueCallerLeave"];
    let events = caller_events(&mut events, &caller, &types).await;
    assert_eq!(events["QueueCallerAbandon"]["Queue"], "abandoned");
    assert_eq!(
        events["QueueCallerAbandon"]["OriginalPosition"],
        events["QueueCallerJoin"]["Position"]
    );
}

// The queues of the tests below have two agents.
const RINGING_AGENT: &str = "Local/ringing@ami-test/n";
const ANSWERING_AGENT: &str = "PJSIP/sipp-answer";

/// Puts a caller in the queue, and returns what happens with the agents until
/// the first `last` event.
async fn agent_events(manager: &Manager, queue: &str, last: &str) -> Vec<(String, String)> {
    let mut events = manager.all_events_stream().await;
    let id = unique_id();
    let request = ActionRequest::new("Originate")
        .header("Channel", format!("Local/queue-{queue}@ami-test/n"))
        .header("Application", "Wait")
        .header("Data", "6")
        .header("Async", "true")
        .header("ChannelId", &id);
    manager.send(request).await.unwrap();

    let caller = format!("{id};2");
    let mut found = Vec::new();
    wait_for(&mut events, |event| {
        let AmiEvent::UnknownEvent { event_type, fields } = event else {
            return None;
        };
        if !event_type.starts_with("Agent") || fields.get("Uniqueid") != Some(&caller) {
            return None;
        }
        found.push((event_type.clone(), fields["Interface"].clone()));
        (event_type == last).then_some(())
    })
    .await;
    found
}

fn agent_event(event_type: &str, agent: &str) -> (String, String) {
    (event_type.to_string(), agent.to_string())
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn ringall_queue_calls_every_agent_and_connects_the_one_that_answers() {
    let manager = connect().await;
    let mut events = agent_events(&manager, "ringall", "AgentConnect").await;
    assert_eq!(
        events.pop(),
        Some(agent_event("AgentConnect", ANSWERING_AGENT))
    );
    // Called at the same time, in any order.
    events.sort();
    assert_eq!(
        events,
        [
            agent_event("AgentCalled", RINGING_AGENT),
            agent_event("AgentCalled", ANSWERING_AGENT),
        ]
    );
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn linear_queue_calls_the_next_agent_when_one_does_not_answer() {
    let manager = connect().await;
    assert_eq!(
        agent_events(&manager, "linear", "AgentConnect").await,
        [
            agent_event("AgentCalled", RINGING_AGENT),
            agent_event("AgentRingNoAnswer", RINGING_AGENT),
            agent_event("AgentCalled", ANSWERING_AGENT),
            agent_event("AgentConnect", ANSWERING_AGENT),
        ]
    );
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn paused_agent_is_not_called() {
    let manager = connect().await;
    let request = ActionRequest::new("QueuePause")
        .header("Queue", "paused")
        .header("Interface", RINGING_AGENT)
        .header("Paused", "true");
    manager.send(request).await.unwrap();

    assert_eq!(
        agent_events(&manager, "paused", "AgentConnect").await,
        [
            agent_event("AgentCalled", ANSWERING_AGENT),
            agent_event("AgentConnect", ANSWERING_AGENT),
        ]
    );
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn agents_with_the_lowest_penalty_are_called_first() {
    let manager = connect().await;
    let mut events = manager.all_events_stream().await;
    for (ringing, answering, first, last) in [
        ("1", "2", RINGING_AGENT, "AgentRingNoAnswer"),
        ("4", "3", ANSWERING_AGENT, "AgentConnect"),
    ] {
        for (agent, penalty) in [(RINGING_AGENT, ringing), (ANSWERING_AGENT, answering)] {
            let request = ActionRequest::new("QueuePenalty")
                .header("Queue", "penalty")
                .header("Interface", agent)
                .header("Penalty", penalty);
            manager.send(request).await.unwrap();
            wait_for(&mut events, |event| {
                unknown(event, "QueueMemberPenalty")
                    .filter(|fields| fields["Interface"] == agent && fields["Penalty"] == penalty)
                    .map(|_| ())
            })
            .await;
        }
        assert_eq!(
            agent_events(&manager, "penalty", last).await,
            [agent_event("AgentCalled", first), agent_event(last, first)]
        );
    }
}

// The tests below break the connection with a proxy between the crate and the
// server, because restarting the server would disturb the other tests.

#[derive(Clone, Copy, PartialEq)]
enum Network {
    Up,
    /// Closes the connections, and refuses new ones.
    Down,
    /// Keeps the connections open, but nothing gets through.
    Frozen,
}

struct Proxy {
    port: u16,
    network: watch::Sender<Network>,
    connections: Arc<AtomicUsize>,
}

impl Proxy {
    async fn start() -> Self {
        Self::start_for(options().port).await
    }

    async fn start_for(server_port: u16) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (network, state) = watch::channel(Network::Up);
        let connections = Arc::new(AtomicUsize::new(0));
        let counter = connections.clone();
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                if *state.borrow() == Network::Down {
                    continue;
                }
                let (mut state, counter) = (state.clone(), counter.clone());
                tokio::spawn(async move {
                    counter.fetch_add(1, Ordering::SeqCst);
                    Self::forward(client, server_port, &mut state).await;
                    counter.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        Self {
            port,
            network,
            connections,
        }
    }

    /// Copies data until one side closes the connection or the network goes down.
    async fn forward(
        mut client: TcpStream,
        server_port: u16,
        state: &mut watch::Receiver<Network>,
    ) {
        let server = TcpStream::connect((options().host, server_port)).await;
        let mut server = server.unwrap();
        loop {
            let now = *state.borrow_and_update();
            match now {
                Network::Down => return,
                Network::Frozen => state.changed().await.unwrap(),
                Network::Up => tokio::select! {
                    _ = tokio::io::copy_bidirectional(&mut client, &mut server) => return,
                    _ = state.changed() => {}
                },
            }
        }
    }

    fn set(&self, network: Network) {
        self.network.send(network).unwrap();
    }

    fn resilient_options(&self) -> ResilientOptions {
        ResilientOptions {
            manager_options: ManagerOptions {
                host: "127.0.0.1".to_string(),
                port: self.port,
                ..options()
            },
            heartbeat_interval: 1,
            ..Default::default()
        }
    }
}

const RECOVERY_TIMEOUT: Duration = Duration::from_secs(40);

/// Sends user events straight to the server until `events` delivers one.
async fn wait_until_events_flow<E: std::fmt::Debug>(
    events: &mut (impl Stream<Item = Result<AmiEvent, E>> + Unpin),
) {
    let sender = connect().await;
    let name = unique_id();
    let send = async {
        loop {
            sender
                .send_action(custom("UserEvent", &[("UserEvent", &name)]))
                .await
                .unwrap();
            sleep(Duration::from_millis(200)).await;
        }
    };
    let receive = async {
        while let Some(event) = events.next().await {
            if unknown(&event.unwrap(), "UserEvent").is_some_and(|f| f["UserEvent"] == name) {
                return;
            }
        }
        panic!("stream ended");
    };
    tokio::select! {
        _ = send => unreachable!(),
        result = timeout(RECOVERY_TIMEOUT, receive) => result.expect("events did not resume"),
    }
}

async fn wait_for_connection_lost<E: std::fmt::Debug>(
    events: &mut (impl Stream<Item = Result<AmiEvent, E>> + Unpin),
) {
    wait_for(events, |event| {
        matches!(event, AmiEvent::InternalConnectionLost { .. }).then_some(())
    })
    .await;
}

/// Checks the condition repeatedly until it holds.
async fn eventually(what: &str, mut condition: impl AsyncFnMut() -> bool) {
    timeout(RECOVERY_TIMEOUT, async {
        while !condition().await {
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("did not happen: {what}"));
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn event_stream_resumes_after_the_connection_drops() {
    let proxy = Proxy::start().await;
    let stream = infinite_events_stream(proxy.resilient_options()).await;
    let mut events = Box::pin(stream.unwrap());
    wait_until_events_flow(&mut events).await;

    for _ in 0..2 {
        proxy.set(Network::Down);
        wait_for_connection_lost(&mut events).await;
        proxy.set(Network::Up);
        wait_until_events_flow(&mut events).await;
    }

    // Long enough for a leftover watchdog or heartbeat to connect again.
    sleep(Duration::from_secs(3)).await;
    assert_eq!(proxy.connections.load(Ordering::SeqCst), 1);
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn event_stream_resumes_after_an_outage() {
    let proxy = Proxy::start().await;
    let stream = infinite_events_stream(proxy.resilient_options()).await;
    let mut events = Box::pin(stream.unwrap());

    proxy.set(Network::Down);
    wait_for_connection_lost(&mut events).await;
    // Longer than the immediate attempts, so that it reaches the delayed one.
    let recover = async {
        sleep(Duration::from_secs(2)).await;
        proxy.set(Network::Up);
    };
    tokio::join!(recover, wait_until_events_flow(&mut events));
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn event_stream_resumes_when_the_server_stops_responding() {
    let proxy = Proxy::start().await;
    let stream = infinite_events_stream(proxy.resilient_options()).await;
    let mut events = Box::pin(stream.unwrap());
    wait_until_events_flow(&mut events).await;

    // Only the heartbeat can notice this one.
    proxy.set(Network::Frozen);
    wait_for_connection_lost(&mut events).await;
    proxy.set(Network::Up);
    wait_until_events_flow(&mut events).await;
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn manager_reports_the_loss_and_reconnects_by_itself() {
    let proxy = Proxy::start().await;
    let manager = connect_resilient(proxy.resilient_options()).await.unwrap();
    let mut events = manager.all_events_stream().await;

    for _ in 0..2 {
        proxy.set(Network::Down);
        eventually("report the loss", async || {
            !manager.is_authenticated().await
        })
        .await;
        // The watchdog fails a few times before the server is back.
        sleep(Duration::from_secs(3)).await;
        proxy.set(Network::Up);
        eventually("reconnect", async || manager.is_authenticated().await).await;

        let ping = manager
            .send_action(AmiAction::Ping { action_id: None })
            .await
            .unwrap();
        assert_eq!(ping.response, "Success");
        // Streams opened before the loss keep working.
        wait_until_events_flow(&mut events).await;
    }
    assert_eq!(proxy.connections.load(Ordering::SeqCst), 1);
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn manager_reconnects_when_the_server_stops_responding() {
    let proxy = Proxy::start().await;
    let manager = connect_resilient(proxy.resilient_options()).await.unwrap();

    proxy.set(Network::Frozen);
    eventually("report the loss", async || {
        !manager.is_authenticated().await
    })
    .await;
    proxy.set(Network::Up);
    eventually("reconnect", async || manager.is_authenticated().await).await;
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn disconnect_closes_the_connection_for_good() {
    let proxy = Proxy::start().await;
    let manager = connect_resilient(proxy.resilient_options()).await.unwrap();

    manager.disconnect().await.unwrap();
    eventually("close the connection", async || {
        proxy.connections.load(Ordering::SeqCst) == 0
    })
    .await;
    sleep(Duration::from_secs(3)).await;
    assert_eq!(proxy.connections.load(Ordering::SeqCst), 0);
    assert!(!manager.is_authenticated().await);
}

async fn wait_until_closed(proxy: &Proxy) {
    eventually("close the connection", async || {
        proxy.connections.load(Ordering::SeqCst) == 0
    })
    .await;
    // Long enough for a leftover watchdog to connect again.
    sleep(Duration::from_secs(2)).await;
    assert_eq!(proxy.connections.load(Ordering::SeqCst), 0);
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn dropping_the_last_manager_closes_the_connection() {
    let proxy = Proxy::start().await;
    let manager = connect_resilient(proxy.resilient_options()).await.unwrap();
    let clone = manager.clone();

    drop(manager);
    sleep(Duration::from_secs(2)).await;
    assert_eq!(proxy.connections.load(Ordering::SeqCst), 1);
    assert!(clone.is_authenticated().await);

    drop(clone);
    wait_until_closed(&proxy).await;
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn event_stream_keeps_the_connection_after_dropping_the_manager() {
    let proxy = Proxy::start().await;
    let manager = connect_resilient(proxy.resilient_options()).await.unwrap();
    let mut events = manager.all_events_stream().await;

    drop(manager);
    sleep(Duration::from_secs(2)).await;
    wait_until_events_flow(&mut events).await;

    drop(events);
    wait_until_closed(&proxy).await;
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn dropping_the_infinite_stream_closes_the_connection() {
    let proxy = Proxy::start().await;
    let stream = infinite_events_stream(proxy.resilient_options()).await;
    let mut events = Box::pin(stream.unwrap());
    wait_until_events_flow(&mut events).await;
    // Also with a connection made by the stream itself.
    proxy.set(Network::Down);
    wait_for_connection_lost(&mut events).await;
    proxy.set(Network::Up);
    wait_until_events_flow(&mut events).await;

    drop(events);
    wait_until_closed(&proxy).await;
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn dropping_the_manager_closes_a_frozen_connection() {
    let proxy = Proxy::start().await;
    let manager = connect_resilient(proxy.resilient_options()).await.unwrap();
    proxy.set(Network::Frozen);
    drop(manager);
    // The proxy only notices the close when it reads again.
    proxy.set(Network::Up);
    wait_until_closed(&proxy).await;
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn send_tells_whether_the_action_reached_the_connection() {
    let proxy = Proxy::start().await;
    let mut manager = Manager::new();
    let manager_options = proxy.resilient_options().manager_options;
    manager.connect_and_login(manager_options).await.unwrap();
    let request = || ActionRequest::new("QueueStatus").timeout(Duration::from_secs(1));

    let response = manager.send(request()).await.unwrap();
    assert!(!collected_event_types(&response).is_empty());

    proxy.set(Network::Frozen);
    let result = manager.send(request()).await;
    assert!(
        matches!(result, Err(SendError::NoResponse(AmiError::Timeout))),
        "unexpected result: {result:?}"
    );

    proxy.set(Network::Down);
    eventually("report the loss", async || {
        !manager.is_authenticated().await
    })
    .await;
    let result = manager.send(request()).await;
    assert!(
        matches!(result, Err(SendError::NotSent(AmiError::NotConnected))),
        "unexpected result: {result:?}"
    );
}

fn short_backoff() -> Backoff {
    Backoff::new(Duration::from_millis(200), Duration::from_millis(800))
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn event_stream_with_backoff_waits_between_attempts() {
    let proxy = Proxy::start().await;
    let metrics = ResilientMetrics::new();
    let options = ResilientOptions {
        metrics: Some(metrics.clone()),
        ..proxy.resilient_options()
    };
    let stream = infinite_events_stream_with_backoff(options, short_backoff()).await;
    let mut events = Box::pin(stream.unwrap());

    proxy.set(Network::Down);
    wait_for_connection_lost(&mut events).await;
    let recover = async {
        sleep(Duration::from_secs(3)).await;
        // At least 100, 200 and 400 ms, and then 400 ms each time.
        let attempts = metrics.reconnection_attempts.load(Ordering::SeqCst);
        assert!((3..=9).contains(&attempts), "{attempts} attempts");
        proxy.set(Network::Up);
    };
    tokio::join!(recover, wait_until_events_flow(&mut events));
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn event_stream_with_a_limit_of_attempts_ends_with_an_error() {
    let proxy = Proxy::start().await;
    let backoff = short_backoff().max_attempts(3);
    let stream = infinite_events_stream_with_backoff(proxy.resilient_options(), backoff).await;
    let mut events = Box::pin(stream.unwrap());

    proxy.set(Network::Down);
    wait_for_connection_lost(&mut events).await;
    let last = timeout(EVENT_TIMEOUT, events.next()).await.unwrap();
    assert!(matches!(last, Some(Err(_))), "unexpected: {last:?}");
    assert!(events.next().await.is_none());
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn manager_with_backoff_reconnects_until_the_limit_of_attempts() {
    let proxy = Proxy::start().await;
    let backoff = short_backoff().max_attempts(3);
    let manager = connect_resilient_with_backoff(proxy.resilient_options(), backoff)
        .await
        .unwrap();

    // Shorter than three attempts.
    proxy.set(Network::Down);
    eventually("report the loss", async || {
        !manager.is_authenticated().await
    })
    .await;
    proxy.set(Network::Up);
    eventually("reconnect", async || manager.is_authenticated().await).await;

    // Longer than three attempts, which wait up to a second each for the watchdog.
    proxy.set(Network::Down);
    sleep(Duration::from_secs(7)).await;
    proxy.set(Network::Up);
    sleep(Duration::from_secs(3)).await;
    assert!(!manager.is_authenticated().await);
}

/// Causes events numbered from 1 to `count`, while nobody reads the stream.
async fn send_burst(name: &str, count: usize) {
    let sender = connect().await;
    let mut seen = sender.all_events_stream().await;
    for number in 1..=count {
        let request = ActionRequest::new("UserEvent")
            .header("UserEvent", name)
            .header("Number", number.to_string());
        sender.send(request).await.unwrap();
    }
    wait_for(&mut seen, |event| {
        burst_number(event, name).filter(|number| *number == count)
    })
    .await;
    // The other connection receives them at about the same time.
    sleep(Duration::from_millis(500)).await;
}

fn burst_number(event: &AmiEvent, name: &str) -> Option<usize> {
    unknown(event, "UserEvent")
        .filter(|fields| fields["UserEvent"] == name)
        .map(|fields| fields["Number"].parse().unwrap())
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn slow_reader_loses_only_what_does_not_fit_and_is_told() {
    // Large enough for the events that other tests cause meanwhile, and small
    // enough to not overflow the buffers of those tests.
    const BUFFER: usize = 256;
    const BURST: usize = 300;
    let builder = ResilientBuilder::new(ResilientOptions {
        manager_options: options(),
        buffer_size: BUFFER,
        ..Default::default()
    });
    let mut events = Box::pin(builder.events_stream().await.unwrap());
    wait_until_events_flow(&mut events).await;
    let name = unique_id();
    send_burst(&name, BURST).await;

    let first = timeout(EVENT_TIMEOUT, events.next())
        .await
        .expect("nothing to read");
    assert!(
        matches!(first, Some(Err(AmiError::EventStreamLagged(RecvError::Lagged(lost))))
            if lost as usize >= BURST - BUFFER),
        "unexpected item: {first:?}"
    );

    let kept: Vec<_> = timeout(EVENT_TIMEOUT, events.as_mut().take(BUFFER).collect())
        .await
        .expect("the events in the buffer did not arrive");
    let numbers: Vec<_> = kept
        .iter()
        .filter_map(|event| burst_number(event.as_ref().unwrap(), &name))
        .collect();
    let first = BURST + 1 - numbers.len();
    assert!(!numbers.is_empty());
    assert_eq!(numbers, (first..=BURST).collect::<Vec<_>>());

    wait_until_events_flow(&mut events).await;
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn slow_reader_reconnects_when_the_connection_is_lost() {
    let proxy = Proxy::start().await;
    let options = ResilientOptions {
        buffer_size: 64,
        ..proxy.resilient_options()
    };
    let mut events = Box::pin(infinite_events_stream(options.clone()).await.unwrap());
    let with_backoff = infinite_events_stream_with_backoff(options, short_backoff()).await;
    let mut with_backoff = Box::pin(with_backoff.unwrap());
    wait_until_events_flow(&mut events).await;
    wait_until_events_flow(&mut with_backoff).await;

    send_burst(&unique_id(), 100).await;
    proxy.set(Network::Down);
    sleep(Duration::from_millis(500)).await;

    // Also checks that these functions do not return an error for lost events.
    wait_for_connection_lost(&mut events).await;
    wait_for_connection_lost(&mut with_backoff).await;
    proxy.set(Network::Up);
    wait_until_events_flow(&mut events).await;
    wait_until_events_flow(&mut with_backoff).await;
}

/// Returns the first value that `select` extracts from the messages.
async fn wait_for_message<T>(
    updates: &mut (impl Stream<Item = Update> + Unpin),
    mut select: impl FnMut(&AmiMessage) -> Option<T>,
) -> T {
    let search = async {
        loop {
            if let Update::Message(message) = updates.next().await.expect("stream ended") {
                if let Some(value) = select(&message) {
                    return value;
                }
            }
        }
    };
    let result = timeout(EVENT_TIMEOUT, search).await;
    result.expect("expected message did not arrive")
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn messages_have_every_repeated_header_in_order() {
    let manager = connect().await;
    let mut updates = manager.messages_stream().await;
    let mut events = manager.all_events_stream().await;
    let id = &unique_id();
    originate(&manager, "Local/answer@ami-test", id).await;

    let hangup = wait_for_message(&mut updates, |message| {
        let is_hangup = message.name() == "Hangup" && message.get("Uniqueid") == Some(id);
        is_hangup.then(|| message.clone())
    })
    .await;
    // One for each of the `channelvars` in manager.conf.
    let variables: Vec<_> = hangup.get_all("ChanVariable").collect();
    assert_eq!(variables, ["FOO=", "BAR="]);
    assert_eq!(hangup.headers().next(), Some(("Event", "Hangup")));

    let event = wait_for(&mut events, |event| match event {
        AmiEvent::Hangup(data) if data.uniqueid == *id => Some(event.clone()),
        _ => None,
    })
    .await;
    let json = |event: &AmiEvent| serde_json::to_value(event).unwrap();
    assert_eq!(json(&hangup.event().unwrap()), json(&event));
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn messages_stream_reports_each_connection() {
    let proxy = Proxy::start().await;
    let builder = ResilientBuilder::new(proxy.resilient_options()).backoff(short_backoff());
    let stream = builder.messages_stream().await.unwrap();
    let mut updates = Box::pin(stream.map(|update| update.unwrap()));

    for _ in 0..2 {
        let first = timeout(RECOVERY_TIMEOUT, updates.next()).await.unwrap();
        assert_eq!(first, Some(Update::Connected));
        // Sent right after the login, on every connection.
        wait_for_message(&mut updates, |message| {
            (message.name() == "FullyBooted").then_some(())
        })
        .await;

        proxy.set(Network::Down);
        let rest = updates.as_mut().take_while(|update| match update {
            Update::Message(_) => true,
            Update::Disconnected { .. } => false,
            update => panic!("unexpected update: {update:?}"),
        });
        let read = timeout(EVENT_TIMEOUT, rest.collect::<Vec<_>>()).await;
        read.expect("the loss was not reported");
        proxy.set(Network::Up);
    }
}

/// Makes a call and sends an event, and returns the names of the events that the
/// stream had until the last one. Ignores the ones of other tests.
async fn events_of_a_call(updates: &mut (impl Stream<Item = Update> + Unpin)) -> Vec<String> {
    let sender = connect().await;
    let mut hangups = sender.all_events_stream().await;
    let id = &unique_id();
    originate(&sender, "Local/answer@ami-test/n", id).await;
    wait_for(&mut hangups, |event| match event {
        AmiEvent::Hangup(data) if data.uniqueid == *id => Some(()),
        _ => None,
    })
    .await;
    let last = ActionRequest::new("UserEvent").header("UserEvent", id);
    sender.send(last).await.unwrap();

    let mut names = Vec::new();
    wait_for_message(updates, |message| {
        let is_last = message.get("UserEvent") == Some(id);
        if is_last || message.get("Uniqueid") == Some(id) {
            names.push(message.name().to_string());
        }
        is_last.then_some(())
    })
    .await;
    names
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn filter_only_receives_the_events_with_its_names() {
    let filter = EventFilter::only(["Newchannel", "Hangup", "UserEvent"]);
    let mut manager = Manager::new().with_event_filter(filter);
    let mut updates = manager.messages_stream().await;
    manager.connect_and_login(options()).await.unwrap();

    let names = events_of_a_call(&mut updates).await;
    assert_eq!(names, ["Newchannel", "Hangup", "UserEvent"]);

    // The events of a list do not depend on the filter.
    let list = manager.send(ActionRequest::new("QueueStatus")).await;
    let types = collected_event_types(&list.unwrap());
    assert!(types.contains(&"QueueParams".to_string()), "{types:?}");
}

#[tokio::test]
#[ignore = "needs an Asterisk server"]
async fn filter_of_a_queue_has_its_members_and_not_the_ones_of_others() {
    let queue = EventFilter::queues(["filtered"]);
    let every_queue = EventFilter::every_queue();
    let mut received = Vec::new();
    for filter in [queue, every_queue] {
        let filter = filter.without(["QueueMemberPenalty"]);
        let mut manager = Manager::new().with_event_filter(filter);
        let updates = manager.messages_stream().await;
        manager.connect_and_login(options()).await.unwrap();
        received.push((manager, updates));
    }

    let manager = connect().await;
    let interface = "Local/answer@ami-test";
    // The name of the first one starts with the name of the other.
    for queue in ["filtered-b", "filtered"] {
        manager.send(QueueAdd::new(queue, interface)).await.unwrap();
        let penalty = QueuePenalty::new(interface, 3).queue(queue);
        manager.send(penalty).await.unwrap();
        manager
            .send(QueueRemove::new(queue, interface))
            .await
            .unwrap();
    }

    let mut queues = Vec::new();
    for (_manager, updates) in &mut received {
        let mut seen = Vec::new();
        wait_for_message(updates, |message| {
            let queue = message.get("Queue").expect("an event without a queue");
            assert_ne!(message.name(), "QueueMemberPenalty");
            let added_or_removed = ["QueueMemberAdded", "QueueMemberRemoved"];
            if queue.starts_with("filtered") && added_or_removed.contains(&message.name()) {
                seen.push(queue.to_string());
            }
            let is_last = queue == "filtered" && message.name() == "QueueMemberRemoved";
            is_last.then_some(())
        })
        .await;
        queues.push(seen);
    }
    assert_eq!(queues[0], ["filtered", "filtered"]);
    assert_eq!(
        queues[1],
        ["filtered-b", "filtered-b", "filtered", "filtered"]
    );
}

#[tokio::test]
#[ignore = "needs an Asterisk server"]
async fn filter_of_a_tenant_has_its_channels_and_not_the_ones_of_others() {
    // The phone `sipp-answer` is of the tenant `acme`, and `sipp-busy` of `globex`.
    let filter = EventFilter::tenants(["globex"])
        .or(EventFilter::queues(["globex-queue"]))
        .or(EventFilter::with_value("Event", ["UserEvent"]));
    let mut manager = Manager::new().with_event_filter(filter);
    let mut updates = manager.messages_stream().await;
    manager.connect_and_login(options()).await.unwrap();
    let ids = [unique_id(), unique_id()];
    for (id, phone) in ids.iter().zip(["sipp-answer", "sipp-busy"]) {
        let call = Originate::to_application(format!("PJSIP/{phone}"), "Wait", "1");
        manager.send(call.channel_id(id)).await.unwrap();
    }

    let mut names = Vec::new();
    let add = QueueAdd::new("globex-queue", "Local/answer@ami-test");
    manager.send(add).await.unwrap();
    let user_event = ActionRequest::new("UserEvent").header("UserEvent", &ids[1]);
    manager
        .send(user_event.header("Uniqueid", &ids[1]))
        .await
        .unwrap();

    wait_for_message(&mut updates, |message| {
        let is_ours = message.headers().any(|(header, value)| {
            // `CEL` writes `TenantID`.
            (header.to_lowercase().ends_with("tenantid") && value == "globex")
                || (header == "Queue" && value == "globex-queue")
                || (header == "Event" && value == "UserEvent")
        });
        assert!(is_ours, "{message:?}");
        let ids_of_event = [message.get("Uniqueid"), message.get("DestUniqueid")];
        if message.get("Queue").is_some() || ids_of_event.contains(&Some(&ids[1])) {
            names.push(message.name().to_string());
        }
        let has = |name: &str| names.iter().any(|seen| seen == name);
        let last = ["Hangup", "QueueMemberAdded", "UserEvent"];
        last.into_iter().all(has).then_some(())
    })
    .await;
    // The only channel of `DialBegin` is the one that is called.
    for name in ["Newchannel", "DialBegin"] {
        assert!(names.contains(&name.to_string()), "{names:?}");
    }
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn filter_excludes_the_events_with_its_names() {
    let filter = EventFilter::except(["Newchannel", "Newstate"]);
    let mut manager = Manager::new().with_event_filter(filter);
    let mut updates = manager.messages_stream().await;
    manager.connect_and_login(options()).await.unwrap();

    let names = events_of_a_call(&mut updates).await;
    assert!(names.contains(&"Hangup".to_string()), "{names:?}");
    // `HangupRequest` and others are not excluded by a part of their name.
    assert!(names.len() > 3, "{names:?}");
    assert!(!names.iter().any(|name| name == "Newchannel"), "{names:?}");
    assert!(!names.iter().any(|name| name == "Newstate"), "{names:?}");
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn filter_without_events_only_sends_actions() {
    let mut manager = Manager::new().with_event_filter(EventFilter::none());
    let mut updates = manager.messages_stream().await;
    manager.connect_and_login(options()).await.unwrap();
    let list = manager.send(ActionRequest::new("QueueStatus")).await;
    assert!(!collected_event_types(&list.unwrap()).is_empty());

    let user_event = ActionRequest::new("UserEvent").header("UserEvent", unique_id());
    manager.send(user_event).await.unwrap();
    sleep(Duration::from_secs(1)).await;
    // Only the events of the list, which other streams also have.
    assert_eq!(updates.next().await, Some(Update::Connected));
    while let Ok(Some(update)) = timeout(Duration::from_millis(100), updates.next()).await {
        assert!(
            matches!(&update, Update::Message(message) if message.name().starts_with("Queue")),
            "{update:?}"
        );
    }
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn filter_is_set_again_after_a_reconnection() {
    let proxy = Proxy::start().await;
    let builder = ResilientBuilder::new(proxy.resilient_options())
        .backoff(short_backoff())
        .event_filter(EventFilter::only(["Hangup", "UserEvent"]));
    let stream = builder.messages_stream().await.unwrap();
    let mut updates = Box::pin(stream.map(|update| update.unwrap()));
    assert_eq!(
        events_of_a_call(&mut updates).await,
        ["Hangup", "UserEvent"]
    );

    proxy.set(Network::Down);
    sleep(Duration::from_millis(500)).await;
    proxy.set(Network::Up);
    let reconnected = updates
        .as_mut()
        .filter(|update| *update == Update::Connected);
    timeout(RECOVERY_TIMEOUT, Box::pin(reconnected).next())
        .await
        .expect("did not reconnect");
    assert_eq!(
        events_of_a_call(&mut updates).await,
        ["Hangup", "UserEvent"]
    );
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn filter_that_the_server_refuses_fails_the_login() {
    let options = ManagerOptions {
        username: "no-filter".to_string(),
        ..options()
    };
    Manager::new()
        .connect_and_login(options.clone())
        .await
        .unwrap();
    let mut manager = Manager::new().with_event_filter(EventFilter::only(["Hangup"]));
    match manager.connect_and_login(options).await {
        Err(AmiError::ActionFailed { response }) => {
            assert_eq!(response.message.as_deref(), Some("Permission denied"));
        }
        result => panic!("unexpected result: {result:?}"),
    }
    assert!(!manager.is_authenticated().await);
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn state_is_queried_in_the_connection_of_the_messages() {
    let proxy = Proxy::start().await;
    let builder = ResilientBuilder::new(proxy.resilient_options()).backoff(short_backoff());
    let (manager, mut updates) = builder.connect_with_messages().await.unwrap();

    for _ in 0..2 {
        let connected = async { while updates.next().await != Some(Update::Connected) {} };
        let result = timeout(RECOVERY_TIMEOUT, connected).await;
        result.expect("did not connect");
        assert_eq!(proxy.connections.load(Ordering::SeqCst), 1);
        let queues = manager.send(ActionRequest::new("QueueStatus")).await;
        assert!(!collected_event_types(&queues.unwrap()).is_empty());

        // The events of its own actions also arrive.
        let name = &unique_id();
        let event = ActionRequest::new("UserEvent").header("UserEvent", name);
        manager.send(event).await.unwrap();
        wait_for_message(&mut updates, |message| {
            (message.get("UserEvent") == Some(name)).then_some(())
        })
        .await;

        proxy.set(Network::Down);
        sleep(Duration::from_millis(300)).await;
        proxy.set(Network::Up);
    }

    drop(updates);
    drop(manager);
    wait_until_closed(&proxy).await;
}

/// Applications can make an ID from the message, to ignore duplicates.
#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn event_is_identical_in_every_connection() {
    let (first, second) = (connect().await, connect().await);
    let mut first_updates = first.messages_stream().await;
    let mut second_updates = second.messages_stream().await;
    let name = &unique_id();
    let request = || {
        ActionRequest::new("UserEvent")
            .header("UserEvent", name)
            .header("ActionID", "same")
    };
    let sender = connect().await;
    sender.send(request()).await.unwrap();
    sender.send(request()).await.unwrap();

    let is_mine =
        |message: &AmiMessage| (message.get("UserEvent") == Some(name)).then(|| message.clone());
    let mut events = Vec::new();
    for _ in 0..2 {
        let event = wait_for_message(&mut first_updates, is_mine).await;
        assert!(event.get("Timestamp").is_some(), "{event:?}");
        assert_eq!(wait_for_message(&mut second_updates, is_mine).await, event);
        events.push(event);
    }
    // Two events with the same content are not the same event.
    assert_ne!(events[0], events[1]);
}

#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn action_fails_at_once_when_the_connection_is_lost() {
    let proxy = Proxy::start().await;
    let builder = ResilientBuilder::new(proxy.resilient_options());
    let manager = builder.connect().await.unwrap();
    let call = tokio::spawn(async move {
        // Without `Async`, the response comes when the call is answered or fails.
        let request = ActionRequest::new("Originate")
            .header("Channel", "Local/ringing@ami-test/n")
            .header("Application", "Wait")
            .header("Data", "1")
            .header("Timeout", "20000")
            .timeout(Duration::from_secs(30));
        manager.send(request).await
    });
    sleep(Duration::from_millis(500)).await;
    assert!(!call.is_finished());

    proxy.set(Network::Down);
    let result = timeout(Duration::from_secs(2), call).await;
    let result = result.expect("waited for the timeout").unwrap();
    assert!(
        matches!(
            result,
            Err(SendError::NoResponse(AmiError::ConnectionClosed))
        ),
        "unexpected result: {result:?}"
    );
}

/// The server handles one action at a time in each connection, so the ping of the
/// heartbeat waits for the call.
#[tokio::test]
#[ignore = "requires a running Asterisk server"]
async fn heartbeat_waits_for_an_action_that_takes_long() {
    let options = ResilientOptions {
        manager_options: options(),
        heartbeat_interval: 1,
        ..Default::default()
    };
    let headers = |timeout| {
        [
            ("Channel", "Local/ringing@ami-test/n"),
            ("Application", "Wait"),
            ("Data", "1"),
            ("Timeout", timeout),
        ]
    };
    let connect = || async {
        let builder = ResilientBuilder::new(options.clone());
        builder.connect_with_messages().await.unwrap()
    };
    let ((manager, mut updates), (old_manager, mut old_updates)) =
        tokio::join!(connect(), connect());

    // Two calls at the same time: the server makes one after the other.
    let call = || {
        let request = ActionRequest::new("Originate").timeout(Duration::from_secs(20));
        let request = headers("7000")
            .into_iter()
            .fold(request, |request, (name, value)| {
                request.header(name, value)
            });
        manager.send(request)
    };
    // `send_action` stops waiting after 10 seconds, but the server is still busy.
    let old_call = custom("Originate", &headers("13000"));
    let (first, second, old_result) =
        tokio::join!(call(), call(), old_manager.send_action(old_call));
    for result in [first, second] {
        assert_refused(result);
    }
    assert!(matches!(old_result, Err(AmiError::Timeout)));

    // After the calls, both connections still work.
    for (manager, updates) in [(manager, &mut updates), (old_manager, &mut old_updates)] {
        manager.send(ActionRequest::new("Ping")).await.unwrap();
        while let Ok(update) = timeout(Duration::from_millis(100), updates.next()).await {
            let is_loss = matches!(update, Some(Update::Disconnected { .. }));
            assert!(!is_loss, "declared lost: {update:?}");
        }
    }
}

mod actions {
    use super::*;
    use asterisk_manager::actions::*;
    use asterisk_manager::events::{Event, ListDialplan, QueueEntry};

    /// Reads a variable of a channel, by the name or the unique ID of the channel.
    async fn variable(manager: &Manager, channel: &str, name: &str) -> String {
        let response = manager.send(Getvar::of_channel(channel, name)).await;
        Getvar::value(&response.unwrap()).to_string()
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn originate_sets_the_exact_value_of_each_variable() {
        let manager = connect().await;
        let mut events = manager.all_events_stream().await;
        let id = &unique_id();
        let values = [
            ("PLAIN", "42"),
            ("COMMA", "Doe, Zoë"),
            ("INJECTED", "x,ADMIN=1"),
            ("QUOTES", r#""Ana" said "a,b""#),
            ("BACKSLASH", r"C:\calls\, \\"),
            ("PARENTHESES", "(a,b) [c,d] )("),
            ("EQUALS", "a=b=c"),
            ("DOLLAR", "${EXTEN} $[1+1]"),
            ("EMPTY", ""),
        ];
        let call = Originate::to_application("Local/answer@ami-test/n", "Wait", "3")
            .channel_id(id)
            .caller_id("Sales <200>")
            .account("acme")
            .ring_timeout(Duration::from_secs(5));
        let call = values
            .into_iter()
            .fold(call, |call, (name, value)| call.variable(name, value))
            .variable("TWICE", "first")
            .variable("TWICE", "second");
        let response = manager.send(call).await.unwrap();

        let result = wait_for(&mut events, |event| {
            unknown(event, "OriginateResponse")
                .filter(|fields| fields.get("ActionID") == response.action_id.as_ref())
                .cloned()
        })
        .await;
        assert_eq!(result["Response"], "Success");
        for (name, value) in values {
            assert_eq!(variable(&manager, id, name).await, value, "{name}");
        }
        assert_eq!(variable(&manager, id, "ADMIN").await, "");
        assert_eq!(variable(&manager, id, "TWICE").await, "second");

        manager.send(Hangup::new(id).cause(17)).await.unwrap();
        let hangup = wait_for(&mut events, |event| match event {
            AmiEvent::Hangup(data) if data.uniqueid == *id => Some(data.clone()),
            _ => None,
        })
        .await;
        assert_eq!(hangup.cause.as_deref(), Some("17"));
        assert_eq!(hangup.other["AccountCode"], "acme");
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn originate_can_wait_for_the_answer() {
        let manager = connect().await;
        let answered = Originate::to_application("Local/answer@ami-test/n", "Wait", "1");
        manager.send(answered.wait_for_answer()).await.unwrap();

        // Rings for longer than the default timeout of an action.
        let ringing = Originate::to_application("Local/ringing@ami-test/n", "Wait", "1")
            .ring_timeout(Duration::from_secs(11));
        let result = manager.send(ringing.wait_for_answer()).await;
        assert_refused(result);
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn redirect_moves_both_sides_of_a_call() {
        let manager = connect().await;
        let mut events = manager.all_events_stream().await;
        let (id, other_id) = (&unique_id(), &unique_id());
        let call = Originate::to_extension("Local/answer@ami-test/n", "ami-test", "answer")
            .channel_id(id)
            .other_channel_id(other_id);
        manager.send(call).await.unwrap();
        // Both sides are in the dialplan or in an application by then.
        for channel in [id, other_id] {
            wait_for(&mut events, |event| {
                unknown(event, "Newexten")
                    .filter(|fields| fields["Uniqueid"] == *channel)
                    .filter(|fields| fields["Application"] == "Wait")
                    .map(|_| ())
            })
            .await;
        }

        let redirect = Redirect::new(id, "ami-test", "busy")
            .extra_channel_to(other_id, "ami-test", "busy", "1");
        manager.send(redirect).await.unwrap();
        let mut left = vec![id, other_id];
        while !left.is_empty() {
            let (hung_up, cause) = wait_for(&mut events, |event| match event {
                AmiEvent::Hangup(data) if left.iter().any(|id| **id == data.uniqueid) => {
                    Some((data.uniqueid.clone(), data.cause.clone()))
                }
                _ => None,
            })
            .await;
            assert_eq!(cause.as_deref(), Some("17"));
            left.retain(|id| **id != hung_up);
        }
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn queue_member_has_what_the_actions_say() {
        let manager = connect().await;
        let mut events = manager.all_events_stream().await;
        let interface = &format!("Local/{}@ami-test", unique_id());
        let member = async |events: &mut _, name: &str| {
            wait_for(events, |event| {
                unknown(event, name)
                    .filter(|fields| fields["Interface"] == *interface)
                    .cloned()
            })
            .await
        };

        let add = QueueAdd::new("members", interface)
            .member_name("Ana, sales")
            .penalty(3)
            .paused()
            .reason("new")
            .state_interface("PJSIP/sipp-answer")
            .wrapup_time(Duration::from_secs(7));
        manager.send(add).await.unwrap();
        let added = member(&mut events, "QueueMemberAdded").await;
        for (name, value) in [
            ("Queue", "members"),
            ("MemberName", "Ana, sales"),
            ("Penalty", "3"),
            ("Paused", "1"),
            ("PausedReason", "new"),
            ("StateInterface", "PJSIP/sipp-answer"),
            ("Wrapuptime", "7"),
        ] {
            assert_eq!(added[name], value, "{name}");
        }

        let unpause = QueuePause::unpause(interface).queue("members");
        manager.send(unpause).await.unwrap();
        let unpaused = member(&mut events, "QueueMemberPause").await;
        assert_eq!(unpaused["Paused"], "0");
        manager
            .send(QueuePause::pause(interface).reason("lunch"))
            .await
            .unwrap();
        let paused = member(&mut events, "QueueMemberPause").await;
        assert_eq!(paused["PausedReason"], "lunch");

        manager
            .send(QueueRemove::new("members", interface))
            .await
            .unwrap();
        member(&mut events, "QueueMemberRemoved").await;
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn variables_are_set_and_read() {
        let manager = connect().await;
        let name = &unique_id();
        let read = async || {
            let response = manager.send(Getvar::global(name)).await.unwrap();
            Getvar::value(&response).to_string()
        };
        assert_eq!(read().await, "");
        let value = r#"a, "b" \ c=d"#;
        manager.send(Setvar::global(name, value)).await.unwrap();
        assert_eq!(read().await, value);

        let id = &unique_id();
        let call = Originate::to_application("Local/answer@ami-test/n", "Wait", "2");
        manager.send(call.channel_id(id)).await.unwrap();
        eventually("create the channel", async || {
            let set = Setvar::of_channel(id, "CUSTOMER", "42");
            manager.send(set).await.is_ok()
        })
        .await;
        assert_eq!(variable(&manager, id, "CUSTOMER").await, "42");
    }

    /// The events of a list that `choose` accepts.
    pub(super) async fn listed<T>(
        manager: &Manager,
        action: impl Into<ActionRequest>,
        choose: impl Fn(Event) -> Option<T>,
    ) -> Vec<T> {
        let messages = manager.list(action).await.unwrap();
        messages
            .iter()
            .map(Event::from)
            .filter_map(choose)
            .collect()
    }

    /// The callers of a queue, in order.
    async fn callers(manager: &Manager, queue: &str) -> Vec<QueueEntry> {
        let choose = |event| match event {
            Event::QueueEntry(entry) => Some(entry),
            _ => None,
        };
        listed(manager, QueueStatus::new().queue(queue), choose).await
    }

    async fn dialplan_step(manager: &Manager, extension: &str) -> Option<ListDialplan> {
        let action = ShowDialPlan::new().context("ami-test").extension(extension);
        match manager.list(action).await {
            Ok(messages) => messages.iter().find_map(|message| match message.into() {
                Event::ListDialplan(step) => Some(step),
                _ => None,
            }),
            Err(SendError::Refused(_)) => None,
            Err(error) => panic!("{error}"),
        }
    }

    #[tokio::test]
    #[ignore = "needs an Asterisk server"]
    async fn list_has_only_its_own_messages_and_is_empty_for_other_answers() {
        let manager = connect().await;
        let queues = |queue| {
            listed(
                &manager,
                QueueSummary::new().queue(queue),
                |event| match event {
                    Event::QueueSummary(summary) => Some(summary.queue),
                    other => panic!("{other:?}"),
                },
            )
        };
        let (first, second) = tokio::join!(queues("listed"), queues("members"));
        assert_eq!(
            (first, second),
            (vec!["listed".into()], vec!["members".into()])
        );

        assert!(manager
            .list(ActionRequest::new("Ping"))
            .await
            .unwrap()
            .is_empty());
        let unknown = manager.list(ShowDialPlan::new().context("missing")).await;
        assert_refused(unknown);
    }

    #[tokio::test]
    #[ignore = "needs an Asterisk server"]
    async fn callers_and_member_of_a_queue_are_managed() {
        let manager = connect().await;
        let mut updates = manager.messages_stream().await;
        let interface = "Local/ringing@ami-test/n";
        let penalty = QueuePenalty::new(interface, 4).queue("managed");
        manager.send(penalty).await.unwrap();
        let ring = QueueMemberRingInUse::new(interface, false).queue("managed");
        manager.send(ring).await.unwrap();
        let ring_in_use = wait_for_message(&mut updates, |message| match message.into() {
            Event::QueueMemberRinginuse(member) if member.queue == "managed" => member.ring_in_use,
            _ => None,
        });
        assert!(!ring_in_use.await);
        let status = QueueStatus::new().queue("managed").member(interface);
        let members = listed(&manager, status, |event| match event {
            Event::QueueMember(member) => member.penalty,
            _ => None,
        });
        assert_eq!(members.await, [4]);

        let ids = [unique_id(), unique_id()];
        for (id, count) in ids.iter().zip(1..) {
            let call = Originate::to_application("Local/queue-managed@ami-test/n", "Wait", "20");
            manager.send(call.channel_id(id)).await.unwrap();
            eventually("the caller waits", async || {
                callers(&manager, "managed").await.len() == count
            })
            .await;
        }
        let waiting = callers(&manager, "managed").await;
        let last = waiting[1].channel.clone();
        assert_eq!(waiting[1].uniqueid, format!("{};2", ids[1]));

        let first = QueueChangePriorityCaller::new("managed", &last, 5).immediately();
        manager.send(first).await.unwrap();
        let waiting = callers(&manager, "managed").await;
        assert_eq!(waiting[0].channel, last);
        assert_eq!(
            (waiting[0].position, waiting[0].priority),
            (Some(1), Some(5))
        );

        let withdraw = QueueWithdrawCaller::new("managed", &last).info("closed");
        manager.send(withdraw).await.unwrap();
        eventually("the caller left", async || {
            callers(&manager, "managed").await.len() == 1
        })
        .await;
        let missing = QueueWithdrawCaller::new("managed", "missing");
        let refused = manager.send(missing).await;
        assert_refused(refused);
        manager.send(QueueReset::queue("managed")).await.unwrap();
        for id in ids {
            // Ended already, if its caller left.
            let _ = manager.send(Hangup::new(id)).await;
        }
    }

    #[tokio::test]
    #[ignore = "needs an Asterisk server"]
    async fn supervisor_spies_only_the_chosen_channel() {
        let manager = connect().await;
        let mut updates = manager.messages_stream().await;
        for (mode, options) in [
            (SpyMode::Listen, "uqE"),
            (SpyMode::Whisper, "uqEw"),
            (SpyMode::Barge, "uqEB"),
        ] {
            let (agent, supervisor) = (unique_id(), unique_id());
            let call = Originate::to_application("PJSIP/sipp-answer", "Wait", "20");
            manager
                .send(call.channel_id(&agent).wait_for_answer())
                .await
                .unwrap();
            let spy = Originate::to_spy("PJSIP/sipp-answer", &agent, mode);
            manager.send(spy.channel_id(&supervisor)).await.unwrap();
            let spyee = wait_for_message(&mut updates, |message| match message.into() {
                Event::ChanSpyStart(spy) if spy.spyer.uniqueid == supervisor => spy.spyee,
                _ => None,
            })
            .await;
            assert_eq!(spyee.uniqueid, agent);
            let step = listed(&manager, CoreShowChannels::new(), |event| match event {
                Event::CoreShowChannel(show) if show.channel.uniqueid == supervisor => {
                    Some((show.application, show.application_data))
                }
                _ => None,
            });
            let expected = (
                Some("ChanSpy".to_string()),
                Some(format!("{agent},{options}")),
            );
            assert_eq!(step.await, [expected]);

            // The supervisor leaves with the agent.
            manager.send(Hangup::new(&agent)).await.unwrap();
            let mut has_stopped = false;
            wait_for_message(&mut updates, |message| {
                let ours = message.get("Uniqueid") == Some(supervisor.as_str());
                if let Event::ChanSpyStop(spy) = message.into() {
                    has_stopped |= spy.spyer.uniqueid == supervisor;
                }
                (ours && message.name() == "Hangup").then_some(())
            })
            .await;
            assert!(has_stopped);
        }
    }

    #[tokio::test]
    #[ignore = "needs an Asterisk server"]
    async fn call_is_recorded_until_its_recording_is_stopped() {
        let manager = connect().await;
        let mut updates = manager.messages_stream().await;
        let id = &unique_id();
        let call = Originate::to_application("PJSIP/sipp-answer", "Wait", "20");
        manager
            .send(call.channel_id(id).wait_for_answer())
            .await
            .unwrap();
        // All of it is the name, instead of the start of the options.
        let file = &format!("/tmp/{id},b(c[d.wav");
        let recording = manager.send(MixMonitor::new(id, file)).await.unwrap();
        let recording = MixMonitor::id(&recording).unwrap();
        assert_eq!(variable(&manager, id, "MIXMONITOR_FILENAME").await, *file);
        let stop = || StopMixMonitor::new(id).recording(recording);
        manager.send(stop()).await.unwrap();
        let mut recorded = Vec::new();
        wait_for_message(&mut updates, |message| {
            let (step, event) = match message.into() {
                Event::MixMonitorStart(event) => ("start", event),
                Event::MixMonitorStop(event) => ("stop", event),
                _ => return None,
            };
            if event.channel.uniqueid == *id {
                recorded.push(step);
            }
            (step == "stop" && recorded.len() == 2).then_some(())
        })
        .await;
        assert_eq!(recorded, ["start", "stop"]);
        let again = manager.send(stop()).await;
        assert_refused(again);
        manager.send(Hangup::new(id)).await.unwrap();
    }

    #[tokio::test]
    #[ignore = "needs an Asterisk server"]
    async fn dialplan_is_listed_changed_and_loaded_again() {
        let manager = connect().await;
        let busy = dialplan_step(&manager, "busy").await.unwrap();
        assert_eq!(
            (busy.context.as_str(), busy.priority.as_deref()),
            ("ami-test", Some("1"))
        );
        assert_eq!(busy.application.as_deref(), Some("Hangup"));
        assert_eq!(busy.application_data.as_deref(), Some("17"));

        let add = |data| DialplanExtensionAdd::new("ami-test", "added", 1, "NoOp", data);
        manager.send(add("a,b")).await.unwrap();
        let added = dialplan_step(&manager, "added").await.unwrap();
        assert_eq!(added.application_data.as_deref(), Some("a,b"));
        let again = manager.send(add("c")).await;
        assert_refused(again);
        manager.send(add("c").replace()).await.unwrap();
        let replaced = dialplan_step(&manager, "added").await.unwrap();
        assert_eq!(replaced.application_data.as_deref(), Some("c"));
        let remove = DialplanExtensionRemove::new("ami-test", "added");
        manager.send(remove).await.unwrap();
        assert_eq!(dialplan_step(&manager, "added").await, None);

        manager.send(add("d")).await.unwrap();
        manager.send(Reload::dialplan()).await.unwrap();
        assert_eq!(dialplan_step(&manager, "added").await, None);
        assert!(dialplan_step(&manager, "busy").await.is_some());
        manager.send(Reload::module("pbx_config")).await.unwrap();
        let missing = manager.send(Reload::module("missing")).await;
        assert_refused(missing);
    }

    #[tokio::test]
    #[ignore = "needs an Asterisk server"]
    async fn state_of_the_extensions_is_asked() {
        let manager = connect().await;
        let state = async |extension| {
            let action = ExtensionState::new("ami-test", extension);
            let response = manager.send(action).await.unwrap();
            response.fields["Status"].as_str().unwrap().to_string()
        };
        assert_eq!(state("missing").await, "-1");
        assert_ne!(state("hinted").await, "-1");
        let hints = listed(&manager, ExtensionStateList::new(), |event| match event {
            Event::ExtensionStatus(status) => status.hint,
            _ => None,
        });
        assert!(hints.await.contains(&"PJSIP/sipp-answer".to_string()));
    }

    #[tokio::test]
    #[ignore = "needs an Asterisk server"]
    async fn phones_are_listed_with_their_contacts() {
        let manager = connect().await;
        let phones = listed(&manager, PJSIPShowEndpoints::new(), |event| match event {
            Event::EndpointList(phone) => Some((phone.endpoint.clone(), phone)),
            other => panic!("{other:?}"),
        });
        let phones: HashMap<_, _> = phones.await.into_iter().collect();
        let phone = &phones["acme-100"];
        assert_eq!(phone.aors, ["sipp-answer"]);
        let contact = "sipp-answer/sip:answer@sipp-answer:5060";
        assert_eq!(phone.contacts, [contact]);
        assert!(phone.device_state.is_some() && phone.active_channels.is_some());
        let both = ["sipp-busy/sip:busy@sipp-busy:5060", contact];
        assert_eq!(phones["two-aors"].contacts, both);
        let nobody = &phones["sipp-call"];
        assert_eq!(
            (nobody.contacts.len(), nobody.active_channels.is_some()),
            (0, true)
        );
        assert_eq!(nobody.device_state.as_deref(), Some("Unavailable"));

        // One phone registers, and unregisters a moment later, over and over.
        let search = async {
            loop {
                let messages = match manager.list(PJSIPShowContacts::new()).await {
                    Ok(messages) => messages,
                    Err(SendError::Refused(_)) => Vec::new(),
                    Err(error) => panic!("{error}"),
                };
                for message in &messages {
                    let Event::ContactList(contact) = Event::from(message) else {
                        panic!("no type: {message:?}");
                    };
                    if contact.endpoint.as_deref() == Some("sipp-register") {
                        return contact;
                    }
                }
                sleep(Duration::from_millis(20)).await;
            }
        };
        let contact = timeout(EVENT_TIMEOUT, search).await;
        let contact = contact.expect("nobody registered");
        assert!(contact.uri.starts_with("sip:sipp-register@"), "{contact:?}");
        assert!(contact.expiration > Some(std::time::SystemTime::now()));
        assert!(contact.status.is_some() && contact.via_address.is_some());
    }

    #[tokio::test]
    #[ignore = "needs an Asterisk server"]
    async fn channel_is_muted_and_gets_digits() {
        let manager = connect().await;
        let mut updates = manager.messages_stream().await;
        let id = &unique_id();
        let call = Originate::to_application("PJSIP/sipp-answer", "Wait", "20");
        let call = call.channel_id(id).wait_for_answer();
        manager.send(call).await.unwrap();
        for audio in [MutedAudio::Said, MutedAudio::Heard, MutedAudio::Both] {
            manager.send(MuteAudio::mute(id, audio)).await.unwrap();
            manager.send(MuteAudio::unmute(id, audio)).await.unwrap();
        }
        let digit = PlayDTMF::new(id, '5').duration(Duration::from_millis(100));
        manager.send(digit).await.unwrap();
        manager
            .send(PlayDTMF::new(id, '#').received())
            .await
            .unwrap();
        // Only the one that it receives has an event.
        let digit = wait_for_message(&mut updates, |message| match message.into() {
            Event::DTMFEnd(key) if key.channel.uniqueid == *id => Some((key.digit, key.direction)),
            _ => None,
        });
        let expected = (Some("#".to_string()), Some("Received".to_string()));
        assert_eq!(digit.await, expected);
        manager.send(Hangup::new(id)).await.unwrap();
        let unknown = manager
            .send(MuteAudio::mute("missing", MutedAudio::Both))
            .await;
        assert_refused(unknown);
    }

    #[tokio::test]
    #[ignore = "needs an Asterisk server"]
    async fn module_is_unloaded_loaded_and_listed() {
        let manager = connect().await;
        let mut updates = manager.messages_stream().await;
        let listed = async || {
            let response = manager.send(ModuleShow::like("APP_ECHO")).await.unwrap();
            ModuleShow::modules(&response)
        };
        let echo = listed().await.remove(0);
        assert_eq!((echo.name.as_str(), echo.is_running), ("app_echo.so", true));
        assert_eq!((echo.use_count, echo.support_level.as_str()), (0, "core"));
        assert!(!echo.description.is_empty());

        manager.send(ModuleLoad::unload("app_echo")).await.unwrap();
        assert_eq!(listed().await, []);
        let is_missing = manager.send(ModuleCheck::new("app_echo")).await;
        assert_refused(is_missing);
        manager.send(ModuleLoad::load("app_echo")).await.unwrap();
        manager.send(ModuleCheck::new("app_echo")).await.unwrap();
        manager.send(ModuleLoad::refresh("app_echo")).await.unwrap();
        assert_eq!(listed().await, [echo]);

        let unknown = manager.send(ModuleLoad::load("app_missing")).await;
        assert_refused(unknown);
        // Other parts of the server use it.
        let in_use = manager.send(ModuleLoad::unload("res_pjsip")).await;
        assert_refused(in_use);

        let mut events = Vec::new();
        wait_for_message(&mut updates, |message| {
            events.push(match message.into() {
                Event::Load(change) => ("load", change.module, change.status),
                Event::Unload(change) => ("unload", change.module, change.status),
                _ => return None,
            });
            (events.len() == 2).then_some(())
        })
        .await;
        let success = |name| (name, "app_echo.so".to_string(), Some("Success".to_string()));
        assert_eq!(events, [success("unload"), success("load")]);

        // Every line of the table but the first and the last one is a module.
        let response = manager.send(ModuleShow::new()).await.unwrap();
        let lines = response.command_output.as_ref().unwrap().len();
        assert_eq!(ModuleShow::modules(&response).len(), lines - 2);
    }
}

/// The state that is kept from the events has to be the one that the server has.
mod live {
    use super::*;
    use asterisk_manager::actions::*;
    use asterisk_manager::events::Event;
    use asterisk_manager::live::{Change, Live, RegistrationStatus, State};

    pub(super) async fn until<S: Stream<Item = Update> + Unpin>(
        live: &mut Live<S>,
        wanted: &Change,
    ) {
        let search = async { while live.next().await.as_ref().expect("ended") != wanted {} };
        let result = timeout(RECOVERY_TIMEOUT, search).await;
        assert!(result.is_ok(), "no {wanted:?}");
    }

    /// The queue `followed`, the channels of these calls, and every phone but the one that
    /// registers all the time. The other tests change the rest.
    fn summary(state: &State, ids: &[String]) -> Vec<String> {
        let mut lines = Vec::new();
        if let Some(queue) = state.queue("followed") {
            for (interface, member) in &queue.members {
                lines.push(format!(
                    "member {interface} {:?} {:?} {:?} {:?} {:?}",
                    member.member_name,
                    member.penalty,
                    member.paused,
                    member.paused_reason,
                    member.calls_taken
                ));
            }
            for caller in &queue.callers {
                lines.push(format!(
                    "caller {} {:?}",
                    caller.uniqueid, caller.caller_id_number
                ));
            }
        }
        let mut channels: Vec<_> = state
            .channels()
            .filter(|live| ids.contains(live.channel.linkedid.as_ref().unwrap()))
            .map(|live| {
                format!(
                    "channel {} {} {:?} {:?} bridge {:?}",
                    live.channel.uniqueid,
                    live.channel.name,
                    live.channel.state,
                    live.channel.caller_id_number,
                    live.bridge_uniqueid
                )
            })
            .collect();
        channels.sort();
        lines.extend(channels);
        let phones = state
            .phones()
            .filter(|phone| phone.endpoint != "sipp-register");
        lines.extend(phones.map(|phone| {
            let contacts: Vec<_> = phone.contacts.iter().map(|contact| &contact.uri).collect();
            format!("phone {} {contacts:?}", phone.endpoint)
        }));
        lines
    }

    /// What the server answers to who connects now.
    async fn asked(ids: &[String]) -> Vec<String> {
        let manager = connect().await;
        let updates = Box::pin(manager.messages_stream().await);
        let mut live = Live::new(manager, updates).queues().channels().phones();
        until(&mut live, &Change::Ready).await;
        summary(live.state(), ids)
    }

    /// Follows the events until the state is the one that the server answers.
    async fn assert_followed<S: Stream<Item = Update> + Unpin>(
        live: &mut Live<S>,
        ids: &[String],
        what: &str,
        is_reached: impl Fn(&[String]) -> bool,
    ) {
        let mut last = (Vec::new(), Vec::new());
        let search = async {
            loop {
                let server = asked(ids).await;
                // Everything that has arrived.
                while let Ok(change) = timeout(Duration::from_millis(100), live.next()).await {
                    change.expect("ended");
                }
                last = (summary(live.state(), ids), server);
                if last.0 == last.1 && is_reached(&last.0) {
                    return;
                }
            }
        };
        let result = timeout(EVENT_TIMEOUT, search).await;
        assert!(
            result.is_ok(),
            "{what}: {:#?}\nserver: {:#?}",
            last.0,
            last.1
        );
    }

    fn count(lines: &[String], start: &str) -> usize {
        lines.iter().filter(|line| line.starts_with(start)).count()
    }

    #[tokio::test]
    #[ignore = "needs an Asterisk server"]
    async fn state_is_the_one_of_the_server_also_after_a_loss() {
        let proxy = Proxy::start().await;
        let builder = ResilientBuilder::new(proxy.resilient_options()).backoff(short_backoff());
        let (manager, updates) = builder.connect_with_messages().await.unwrap();
        let mut live = Live::new(manager, updates).queues().channels().phones();
        until(&mut live, &Change::Ready).await;

        let server = connect().await;
        let (agent, ringing) = ("PJSIP/sipp-answer", "Local/ringing@ami-test/n");
        let ids = [unique_id(), unique_id(), unique_id()];
        let to_queue = |id: &str| {
            Originate::to_application("Local/queue-followed@ami-test/n", "Wait", "60")
                .channel_id(id)
                .caller_id("Ana <200>")
        };

        // Two callers wait for a member that lets it ring.
        let add = QueueAdd::new("followed", ringing)
            .penalty(2)
            .member_name("Bia");
        server.send(add).await.unwrap();
        server.send(to_queue(&ids[0])).await.unwrap();
        server.send(to_queue(&ids[1])).await.unwrap();
        let waiting = |lines: &[String]| count(lines, "caller") == 2;
        assert_followed(&mut live, &ids, "two callers wait", waiting).await;
        let queued = live.state().channel(&format!("{};2", ids[0])).unwrap();
        assert_eq!(queued.application.as_deref(), Some("Queue"));

        // The first one is answered.
        let pause = QueuePause::pause(ringing).queue("followed").reason("lunch");
        server.send(pause).await.unwrap();
        server.send(QueueAdd::new("followed", agent)).await.unwrap();
        let talking = |lines: &[String]| {
            count(lines, "caller") == 0 && lines.iter().any(|line| line.contains("lunch"))
        };
        assert_followed(&mut live, &ids, "both are answered", talking).await;
        assert!(live
            .state()
            .channels()
            .any(|channel| channel.bridge_uniqueid.is_some()));

        // Without a connection, one call ends, another starts, and a member leaves.
        proxy.set(Network::Down);
        until(&mut live, &Change::NotReady).await;
        assert!(live.state().queue("followed").is_some());
        server.send(Hangup::new(&ids[0])).await.unwrap();
        server
            .send(QueueRemove::new("followed", ringing))
            .await
            .unwrap();
        let call = Originate::to_application("Local/answer@ami-test/n", "Wait", "60");
        server.send(call.channel_id(&ids[2])).await.unwrap();
        sleep(Duration::from_millis(300)).await;
        proxy.set(Network::Up);
        until(&mut live, &Change::Ready).await;
        let gone = |lines: &[String]| {
            let first = lines.iter().any(|line| line.contains(&ids[0]));
            !first && count(lines, "member") == 1
        };
        assert_followed(&mut live, &ids, "after the loss", gone).await;

        server
            .send(QueueRemove::new("followed", agent))
            .await
            .unwrap();
        for id in &ids[1..] {
            // It may have ended by itself.
            let _ = server.send(Hangup::new(id)).await;
        }
        let empty = |lines: &[String]| count(lines, "member") + count(lines, "channel") == 0;
        assert_followed(&mut live, &ids, "nothing is left", empty).await;
    }

    #[tokio::test]
    #[ignore = "needs an Asterisk server"]
    async fn state_of_a_customer_has_nothing_of_the_others() {
        let acme = Tenant::new("acme");
        let mut manager = Manager::new().with_event_filter(acme.filter());
        let updates = Box::pin(manager.messages_stream().await);
        manager.connect_and_login(options()).await.unwrap();
        let mut live = Live::new(manager, updates).queues().channels().phones();
        live = live.tenant(acme.clone());
        until(&mut live, &Change::Ready).await;

        let server = connect().await;
        let ids = [unique_id(), unique_id()];
        for (id, phone) in ids.iter().zip(["PJSIP/beta-100", "PJSIP/acme-100"]) {
            let call = Originate::to_application(phone, "Wait", "20").channel_id(id);
            server.send(call.wait_for_answer()).await.unwrap();
        }
        let ours = async {
            while live.state().channel(&ids[1]).is_none() {
                live.next().await.expect("ended");
            }
        };
        timeout(EVENT_TIMEOUT, ours).await.expect("no channel");
        // The answers of the server have everybody, unlike the events.
        live.refresh();
        until(&mut live, &Change::Ready).await;
        let state = live.state();
        assert!(state.channel(&ids[0]).is_none() && state.channel(&ids[1]).is_some());
        assert!(state
            .channels()
            .all(|live| acme.owns_channel(&live.channel)));
        let queues: Vec<_> = state.queues().map(|queue| queue.name.as_str()).collect();
        let phones: Vec<_> = state
            .phones()
            .map(|phone| phone.endpoint.as_str())
            .collect();
        assert_eq!((queues, phones), (vec!["acme-sales"], vec!["acme-100"]));
        for id in ids {
            server.send(Hangup::new(id)).await.unwrap();
        }
    }

    /// Waits until a trunk has this status.
    async fn registration_is<S: Stream<Item = Update> + Unpin>(
        live: &mut Live<S>,
        name: &str,
        expected: RegistrationStatus,
    ) {
        let search = async {
            while live.state().registration(name).unwrap().status != expected {
                live.next().await.expect("ended");
            }
        };
        let result = timeout(RECOVERY_TIMEOUT, search).await;
        assert!(result.is_ok(), "{name} is not {expected:?}");
    }

    #[tokio::test]
    #[ignore = "needs an Asterisk server"]
    async fn registrations_of_the_trunks_are_followed() {
        // The filter of the customer leaves out the event, which has no name.
        let tenant = Tenant::new("trunk");
        let filter = tenant.filter().or(EventFilter::only(["Registry"]));
        let mut manager = Manager::new().with_event_filter(filter);
        manager.connect_and_login(options()).await.unwrap();
        let mut updates = manager.messages_stream().await;
        let stream = Box::pin(manager.messages_stream().await);
        let live = Live::new(manager.clone(), stream).registrations();
        let mut live = live.tenant(tenant);
        until(&mut live, &Change::Ready).await;
        // The server may still be starting them.
        for (name, expected) in [
            ("trunk-registered", RegistrationStatus::Registered),
            ("trunk-rejected", RegistrationStatus::Rejected),
            ("trunk-changed", RegistrationStatus::Registered),
        ] {
            registration_is(&mut live, name, expected).await;
        }
        let trunk = live.state().registration("trunk-registered").unwrap();
        assert_eq!(trunk.client_uri.as_deref(), Some("sip:provider@127.0.0.1"));
        assert_eq!(trunk.server_uri.as_deref(), Some("sip:127.0.0.1:5060"));

        let name = "trunk-changed";
        manager.send(PJSIPUnregister::new(name)).await.unwrap();
        registration_is(&mut live, name, RegistrationStatus::Unregistered).await;
        registration_is(
            &mut live,
            "trunk-registered",
            RegistrationStatus::Registered,
        )
        .await;
        manager.send(PJSIPRegister::new(name)).await.unwrap();
        registration_is(&mut live, name, RegistrationStatus::Registered).await;
        // The state is the one of a new answer.
        let list = manager
            .list(PJSIPShowRegistrationsOutbound::new())
            .await
            .unwrap();
        let details = list
            .iter()
            .filter_map(|message| match Event::from(message) {
                Event::OutboundRegistrationDetail(detail) => Some(detail),
                _ => None,
            });
        let details: Vec<_> = details.collect();
        assert_eq!(details.len(), 3, "{details:?}");
        for detail in &details {
            let expected = format!(
                "{:?}",
                live.state().registration(&detail.name).unwrap().status
            );
            assert_eq!(detail.status.as_ref(), Some(&expected));
        }
        assert_eq!(details[0].expiration, Some(Duration::from_secs(120)));
        // The documentation says that this answer has the passwords.
        assert!(list
            .iter()
            .any(|message| message.get("Password") == Some("provider-secret")));

        // It comes also when nothing changes.
        manager
            .send(PJSIPRegister::new("trunk-rejected"))
            .await
            .unwrap();
        let rejected = details
            .iter()
            .find(|detail| detail.name == "trunk-rejected")
            .unwrap();
        let event = wait_for_message(&mut updates, |message| match message.into() {
            Event::Registry(event) if rejected.is_of(&event) => Some(event),
            _ => None,
        });
        assert_eq!(event.await.status.as_deref(), Some("Rejected"));
        let unknown = manager.send(PJSIPRegister::new("trunk-unknown")).await;
        assert_refused(unknown);
    }

    #[tokio::test]
    #[ignore = "needs an Asterisk server"]
    async fn phone_is_followed_while_it_registers() {
        let manager = connect().await;
        let updates = Box::pin(manager.messages_stream().await);
        let mut live = Live::new(manager, updates).phones();
        until(&mut live, &Change::Ready).await;
        assert_eq!(
            live.state().queues().count() + live.state().channels().count(),
            0
        );
        // It registers, and unregisters a moment later, over and over.
        for is_registered in [true, false, true] {
            let change = async {
                loop {
                    let phone = live.state().phone("sipp-register").unwrap();
                    if phone.contacts.is_empty() != is_registered {
                        return;
                    }
                    live.next().await.expect("ended");
                }
            };
            let result = timeout(EVENT_TIMEOUT, change).await;
            result.expect("the registration did not change");
        }
    }
}

/// The records of the calls, the conferences and the parked calls.
mod records {
    use super::actions::listed;
    use super::typed_events::wait_for_event as find;
    use super::*;
    use asterisk_manager::actions::*;
    use asterisk_manager::events::{Cel, ConfbridgeUser, Event, ParkedCall};
    use std::time::SystemTime;

    async fn output(manager: &Manager, command: &str) -> Vec<String> {
        let command = ActionRequest::new("Command").header("Command", command);
        manager.send(command).await.unwrap().command_output.unwrap()
    }

    /// Calls the phone, and connects it to an application.
    async fn call(manager: &Manager, application: &str, data: &str) -> String {
        let id = unique_id();
        let call = Originate::to_application("PJSIP/sipp-answer", application, data);
        manager
            .send(call.channel_id(&id).wait_for_answer())
            .await
            .unwrap();
        id
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn records_have_the_times_and_the_ids_of_the_call() {
        let manager = connect().await;
        let mut updates = manager.messages_stream().await;
        let id = &unique_id();
        let call = Originate::to_extension("PJSIP/sipp-answer", "trace", "phone");
        manager
            .send(call.channel_id(id).caller_id("Ana <200>"))
            .await
            .unwrap();
        // The call has a record, and its steps.
        let (mut record, mut steps) = (None, Vec::new());
        find(&mut updates, |event| {
            match event {
                Event::Cdr(cdr) if cdr.uniqueid.as_ref() == Some(id) => record = Some(cdr),
                Event::CEL(cel) if cel.linkedid.as_ref() == Some(id) => steps.push(cel),
                _ => {}
            }
            let is_over = steps.iter().any(|cel| cel.event_name == "LINKEDID_END");
            (is_over && record.is_some()).then_some(())
        })
        .await;
        let cdr = record.unwrap();
        assert_eq!(cdr.disposition.as_deref(), Some("ANSWERED"), "{cdr:?}");
        assert!(cdr.channel.starts_with("PJSIP/sipp-answer-"));
        assert!(cdr
            .destination_channel
            .unwrap()
            .starts_with("PJSIP/sipp-answer-"));
        assert_eq!(cdr.destination.as_deref(), Some("phone"));
        assert_eq!(cdr.destination_context.as_deref(), Some("trace"));
        assert_eq!(cdr.last_application.as_deref(), Some("Dial"));
        let (start, end) = (cdr.start.unwrap(), cdr.end.unwrap());
        let took = end
            .to_system_time(0)
            .unwrap()
            .duration_since(start.to_system_time(0).unwrap());
        // Each one is cut to whole seconds.
        assert!(took.unwrap().abs_diff(cdr.duration.unwrap()) <= Duration::from_secs(1));
        assert!(cdr.billable.unwrap() >= Duration::from_secs(1) && cdr.answer.is_some());
        // The clock of this server is in UTC.
        let age = SystemTime::now().duration_since(end.to_system_time(0).unwrap());
        assert!(age.unwrap() < Duration::from_secs(30));
        let custom = [("LinkedID", id.as_str()), ("TenantID", "acme")];
        assert_eq!(
            cdr.custom,
            custom.map(|(name, value)| (name.to_string(), value.to_string()))
        );

        let of = |name: &str| steps.iter().find(|cel| cel.event_name == name).expect(name);
        assert_eq!(of("CHAN_START").uniqueid.as_ref(), Some(id));
        assert_eq!(of("CHAN_START").tenant_id.as_deref(), Some("acme"));
        assert!(of("HANGUP").extra.as_ref().unwrap().contains("hangupcause"));
        // The first one in the bridge has no peer.
        let has_peer = |cel: &&Cel| cel.event_name == "BRIDGE_ENTER" && cel.peer.is_some();
        assert_eq!(
            steps.iter().map(|cel| &**cel).filter(has_peer).count(),
            1,
            "{steps:?}"
        );
        assert!(steps.iter().all(|cel| cel.time.is_some()), "{steps:?}");
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn conference_is_managed_until_it_ends() {
        let manager = connect().await;
        let mut updates = manager.messages_stream().await;
        let conference = &unique_id();
        let is_ours = |name: &str| name == conference;
        let mut users = Vec::new();
        for _ in 0..2 {
            let id = call(&manager, "ConfBridge", conference).await;
            let joined = find(&mut updates, |event| match event {
                Event::ConfbridgeJoin(user) if user.channel.uniqueid == id => Some(user),
                _ => None,
            });
            users.push(joined.await);
        }
        assert_eq!((users[0].admin, users[0].muted), (Some(false), Some(false)));
        assert!(users[0].bridge.is_some());
        let names: Vec<_> = users.iter().map(|user| user.channel.name.clone()).collect();

        let user_of = |event, id: &str| match event {
            Event::ConfbridgeList(user) if user.channel.uniqueid == id => Some(user),
            _ => None,
        };
        // Only the one that was chosen is muted, although the names start the same.
        let mute = ConfbridgeMute::new(conference, &names[1]);
        manager.send(mute).await.unwrap();
        let muted = find(&mut updates, |event| match event {
            Event::ConfbridgeMute(user) if is_ours(&user.conference) => Some(user),
            _ => None,
        });
        assert_eq!(muted.await.channel.name, names[1]);
        let list = listed(&manager, ConfbridgeList::new(conference), Some).await;
        assert_eq!(list.len(), 2, "{list:?}");
        for (user, is_muted) in users.iter().zip([false, true]) {
            let id = &user.channel.uniqueid;
            let user = list
                .iter()
                .cloned()
                .find_map(|event| user_of(event, id))
                .unwrap();
            assert_eq!((user.muted, user.waiting), (Some(is_muted), Some(false)));
            assert!(user.answered_for.is_some());
        }
        // The server takes the start of a name.
        let unmute = ConfbridgeUnmute::new(conference, "PJSIP/sipp-an");
        manager.send(unmute).await.unwrap();
        manager
            .send(ConfbridgeUnmute::everyone(conference))
            .await
            .unwrap();

        // Nobody else can enter.
        manager.send(ConfbridgeLock::new(conference)).await.unwrap();
        let rooms = listed(&manager, ConfbridgeListRooms::new(), Some).await;
        let room = rooms.into_iter().find_map(|event| match event {
            Event::ConfbridgeListRooms(room) if is_ours(&room.conference) => Some(room),
            _ => None,
        });
        let room = room.unwrap();
        assert_eq!(
            (room.users, room.locked, room.muted),
            (Some(2), Some(true), Some(false))
        );
        manager
            .send(ConfbridgeUnlock::new(conference))
            .await
            .unwrap();

        // The comma is a part of the name of the file.
        let file = format!("/tmp/{},a.wav", unique_id());
        let record = ConfbridgeStartRecord::new(conference).file(&file);
        manager.send(record).await.unwrap();
        let again = manager.send(ConfbridgeStartRecord::new(conference)).await;
        assert_refused(again);
        find(&mut updates, |event| match event {
            Event::ConfbridgeRecord(event) if is_ours(&event.conference) => Some(()),
            _ => None,
        })
        .await;
        // The channel that records is only in the output of the commands.
        let channels = output(&manager, "core show channels concise").await;
        let recorder = format!("CBRec/{conference}");
        let recorder = channels.iter().find(|line| line.starts_with(&recorder));
        let recorder = recorder.unwrap().split('!').next().unwrap();
        let files = output(&manager, &format!("mixmonitor list {recorder}")).await;
        let start = file.strip_suffix(".wav").unwrap();
        assert!(files.iter().any(|line| line.contains(start)), "{files:?}");
        manager
            .send(ConfbridgeStopRecord::new(conference))
            .await
            .unwrap();

        manager
            .send(ConfbridgeKick::new(conference, &names[0]))
            .await
            .unwrap();
        let mut left: Vec<Box<ConfbridgeUser>> = Vec::new();
        find(&mut updates, |event| {
            if let Event::ConfbridgeLeave(user) = event {
                left.extend(is_ours(&user.conference).then_some(user));
            }
            (!left.is_empty()).then_some(())
        })
        .await;
        assert_eq!(left[0].channel.name, names[0]);
        manager
            .send(ConfbridgeKick::everyone(conference))
            .await
            .unwrap();
        find(&mut updates, |event| match event {
            Event::ConfbridgeEnd(event) if is_ours(&event.conference) => Some(()),
            _ => None,
        })
        .await;
        // Without users, it does not exist.
        assert_refused(manager.list(ConfbridgeList::new(conference)).await);
    }

    async fn parked(
        updates: &mut (impl Stream<Item = Update> + Unpin),
        id: &str,
    ) -> Box<ParkedCall> {
        find(updates, |event| match event {
            Event::ParkedCall(call) if call.parkee.uniqueid == id => Some(call),
            _ => None,
        })
        .await
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn parked_call_is_listed_and_taken() {
        let manager = connect().await;
        let mut updates = manager.messages_stream().await;
        let seconds = |seconds| Some(Duration::from_secs(seconds));
        let lots = listed(&manager, Parkinglots::new(), Some).await;
        let lot = lots.into_iter().find_map(|event| match event {
            Event::Parkinglot(lot) if lot.name == "lot-taken" => Some(lot),
            _ => None,
        });
        let lot = lot.unwrap();
        assert_eq!((lot.start_space, lot.stop_space), (Some(701), Some(702)));
        assert_eq!(lot.time_limit, seconds(45));
        assert!(
            listed(&manager, ParkedCalls::new().parking_lot("lot-taken"), Some)
                .await
                .is_empty()
        );

        // One in the place that it asks for and without a limit, and one with the defaults.
        let ids = [
            call(&manager, "Wait", "20").await,
            call(&manager, "Wait", "20").await,
        ];
        let park = Park::new(&ids[0]).parking_lot("lot-taken").space(702);
        manager.send(park.without_time_limit()).await.unwrap();
        let first = parked(&mut updates, &ids[0]).await;
        assert_eq!((first.space, first.time_limit), (Some(702), None));
        assert_eq!(first.parking_lot.as_deref(), Some("lot-taken"));
        manager
            .send(Park::new(&ids[1]).parking_lot("lot-taken"))
            .await
            .unwrap();
        let second = parked(&mut updates, &ids[1]).await;
        assert_eq!((second.space, second.time_limit), (Some(701), seconds(45)));
        // A moment later, the limits are the same.
        sleep(Duration::from_millis(1100)).await;
        let list = listed(&manager, ParkedCalls::new().parking_lot("lot-taken"), Some).await;
        let mut limits: Vec<_> = list
            .into_iter()
            .map(|event| match event {
                Event::ParkedCall(call) => (call.space, call.time_limit, call.duration),
                other => panic!("{other:?}"),
            })
            .collect();
        limits.sort();
        let [(_, taken, waited), (_, unlimited, _)] = limits[..] else {
            panic!("{limits:?}");
        };
        assert_eq!((taken, unlimited), (seconds(45), None));
        assert!(waited >= seconds(1));

        let taker = call(&manager, "ParkedCall", "lot-taken,701").await;
        let taken = find(&mut updates, |event| match event {
            Event::UnParkedCall(call) if call.parkee.uniqueid == ids[1] => Some(call),
            _ => None,
        });
        assert_eq!(taken.await.retriever.unwrap().uniqueid, taker);
        for id in ids {
            manager.send(Hangup::new(id)).await.unwrap();
        }
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn parked_call_goes_back_to_the_device_of_a_channel() {
        let manager = connect().await;
        let mut updates = manager.messages_stream().await;
        let ids = [
            call(&manager, "Wait", "20").await,
            call(&manager, "Wait", "20").await,
        ];
        let name = |event| match event {
            Event::CoreShowChannel(show) if show.channel.uniqueid == ids[1] => {
                Some(show.channel.name)
            }
            _ => None,
        };
        let name = listed(&manager, CoreShowChannels::new(), name)
            .await
            .remove(0);
        let park = Park::new(&ids[0]).parking_lot("lot-returned");
        let park = park.time_limit(Duration::from_secs(1)).return_to(&name);
        manager.send(park).await.unwrap();
        let mut parker = None;
        // The server dials the name without its end.
        let dialed = find(&mut updates, |event| match event {
            Event::ParkedCall(call) if call.parkee.uniqueid == ids[0] => {
                parker = call.parker_dial_string;
                None
            }
            Event::DialBegin(dial)
                if dial.caller.as_ref().is_some_and(|c| c.uniqueid == ids[0]) =>
            {
                Some(dial.dial_string)
            }
            _ => None,
        });
        assert_eq!(dialed.await.as_deref(), Some("sipp-answer"));
        assert_eq!(parker.as_deref(), Some("PJSIP/sipp-answer"));
        for id in ids {
            manager.send(Hangup::new(id)).await.unwrap();
        }
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn parked_call_ends_by_its_limit_or_by_itself() {
        let manager = connect().await;
        let mut updates = manager.messages_stream().await;
        let ids = [
            call(&manager, "Wait", "20").await,
            call(&manager, "Wait", "20").await,
        ];
        let limit = Duration::from_secs(1);
        manager
            .send(
                Park::new(&ids[0])
                    .parking_lot("lot-ended")
                    .time_limit(limit),
            )
            .await
            .unwrap();
        manager
            .send(Park::new(&ids[1]).parking_lot("lot-ended"))
            .await
            .unwrap();
        parked(&mut updates, &ids[1]).await;
        manager.send(Hangup::new(&ids[1])).await.unwrap();
        let (mut over, mut gave_up) = (None, false);
        find(&mut updates, |event| {
            match event {
                Event::ParkedCallTimeOut(call) if call.parkee.uniqueid == ids[0] => {
                    over = Some(call.time_limit);
                }
                Event::ParkedCallGiveUp(call) => gave_up |= call.parkee.uniqueid == ids[1],
                _ => {}
            }
            (over.is_some() && gave_up).then_some(())
        })
        .await;
        assert_eq!(over, Some(Some(limit)));
    }
}

/// The trace of each call, of a real one of each kind.
mod calls {
    use super::live::until as until_change;
    use super::*;
    use asterisk_manager::actions::*;
    use asterisk_manager::events::{Event, HangupCause, OriginateReason};
    use asterisk_manager::live::{Activity, Call, Change, Direction, Live, RingStatus};
    use asterisk_manager::Tenant;
    use std::pin::Pin;

    type Calls = Live<Pin<Box<dyn Stream<Item = Update> + Send>>>;

    async fn follow(manager: &Manager) -> Calls {
        let updates: Pin<Box<dyn Stream<Item = Update> + Send>> =
            Box::pin(manager.messages_stream().await);
        let trunks = ["PJSIP/trunk-a", "PJSIP/trunk-b", "PJSIP/sipp-call"];
        let mut live = Live::new(manager.clone(), updates).calls().trunks(trunks);
        until_change(&mut live, &Change::Ready).await;
        live
    }

    /// Reads until a call is like this.
    async fn until(live: &mut Calls, id: &str, is_it: impl Fn(&Call) -> bool) {
        let search = async {
            while !live.state().call(id).is_some_and(&is_it) {
                live.next().await.expect("ended");
            }
        };
        let found = timeout(EVENT_TIMEOUT, search).await;
        assert!(found.is_ok(), "{:?}", live.state().call(id).map(steps));
    }

    async fn ended(live: &mut Calls, is_it: impl Fn(&Call) -> bool) -> Call {
        let search = async {
            loop {
                match live.next().await.expect("ended") {
                    Change::CallEnded { call, .. } if is_it(&call) => return *call,
                    _ => {}
                }
            }
        };
        let call = timeout(EVENT_TIMEOUT, search).await.expect("no end");
        assert!(call.is_complete, "{call:?}");
        call
    }

    /// The device of a channel.
    fn who(call: &Call, uniqueid: &str) -> String {
        let name = &call.channel(uniqueid).expect(uniqueid).name;
        name.rsplit_once('-').unwrap().0.to_string()
    }

    /// Each step in a line. Without the `Local` that makes the call, which is only of the
    /// tests, and with the caller as `me`.
    fn steps(call: &Call) -> Vec<String> {
        let me = format!("{};2", call.id);
        let who = |uniqueid: &str| match uniqueid == me {
            true => "me".to_string(),
            false => who(call, uniqueid),
        };
        let text = |text: &Option<String>| text.clone().unwrap_or("-".to_string());
        let mut lines = Vec::new();
        for step in &call.steps {
            let activity = match &step.activity {
                Activity::Ring { to, .. } if *to == call.id && to == &step.uniqueid => continue,
                Activity::Ring {
                    to, queue, status, ..
                } => {
                    let queue = queue.as_ref().map(|queue| format!(" for {queue}"));
                    let status = match status {
                        Some(RingStatus::Answered) => "ANSWER",
                        Some(RingStatus::Busy) => "BUSY",
                        Some(RingStatus::NoAnswer) => "NOANSWER",
                        Some(RingStatus::Cancelled) => "CANCEL",
                        Some(other) => panic!("{other:?}"),
                        None => "-",
                    };
                    format!("ring {}{}: {status}", who(to), queue.unwrap_or_default())
                }
                Activity::Menu {
                    context,
                    digits,
                    choice,
                    ..
                } => {
                    format!("menu {context} [{digits}]: {}", text(choice))
                }
                Activity::Queue { queue, outcome, .. } => format!("queue {queue}: {outcome:?}"),
                Activity::Talk { participants, .. } => {
                    let mut names: Vec<_> = participants
                        .iter()
                        .map(|inside| who(&inside.uniqueid))
                        .collect();
                    names.sort();
                    format!("talk {}", names.join("+"))
                }
                Activity::Transfer {
                    is_attended,
                    extension,
                    transferee,
                    result,
                    ..
                } => {
                    let how = if *is_attended { "attended" } else { "blind" };
                    let transferee = transferee.as_ref().map(|id| who(id));
                    let extension = text(extension);
                    format!(
                        "{how} {} to {extension}: {}",
                        text(&transferee),
                        text(result)
                    )
                }
                Activity::UserEvent { name, fields, .. } => {
                    let fields = fields.iter().map(|(name, value)| format!("{name}={value}"));
                    format!("event {name} [{}]", fields.collect::<Vec<_>>().join(", "))
                }
                Activity::Pickup { target, .. } => {
                    let target = target.as_ref().map(|id| who(id));
                    format!("pickup {}", text(&target))
                }
                Activity::Hold { .. } => "hold".to_string(),
                Activity::Recording { .. } => "recording".to_string(),
                Activity::Spied { by, .. } => format!("spied by {by}"),
                other => panic!("{other:?}"),
            };
            lines.push(format!("{} {activity}", who(&step.uniqueid)));
        }
        lines
    }

    /// Calls an extension of the context, from a caller that only waits.
    fn call_to(id: &str, place: &str) -> ActionRequest {
        let channel = format!("Local/{place}/n");
        let call = Originate::to_application(channel, "Wait", "6");
        call.channel_id(id).caller_id("Ana <200>").into()
    }

    async fn trace(place: &str) -> Call {
        let manager = connect().await;
        let mut live = follow(&manager).await;
        let id = unique_id();
        manager.send(call_to(&id, place)).await.unwrap();
        ended(&mut live, |call| call.id == id).await
    }

    /// Waits for the caller to talk, and does something then. It hangs up when it ends.
    async fn talk_and(place: &str, act: impl AsyncFnOnce(&Manager, &mut Calls, &Call)) -> Call {
        let manager = connect().await;
        let mut live = follow(&manager).await;
        let id = unique_id();
        manager.send(call_to(&id, place)).await.unwrap();
        let talks = |call: &Call| steps(call).iter().any(|step| step.contains(" talk "));
        until(&mut live, &id, talks).await;
        let call = live.state().call(&id).unwrap().clone();
        act(&manager, &mut live, &call).await;
        ended(&mut live, |call| call.id == id).await
    }

    /// The name of the channel of the agent, or of the caller.
    fn name(call: &Call, start: &str) -> String {
        let mut channels = call.channels.iter().rev();
        let channel = channels.find(|channel| channel.name.starts_with(start));
        channel.unwrap().name.clone()
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn direct_call_has_its_result() {
        let abandoned = async {
            let manager = connect().await;
            let mut live = follow(&manager).await;
            let id = unique_id();
            manager.send(call_to(&id, "ringing@trace")).await.unwrap();
            let rings = |call: &Call| steps(call).iter().any(|step| step.contains("ring Local"));
            until(&mut live, &id, rings).await;
            manager.send(Hangup::new(&id)).await.unwrap();
            ended(&mut live, |call| call.id == id).await
        };
        let (answered, busy, unanswered, abandoned) = tokio::join!(
            trace("phone@trace"),
            trace("busy@trace"),
            trace("unanswered@trace"),
            abandoned
        );
        let agent = "PJSIP/sipp-answer";
        let expected = [
            format!("me ring {agent}: ANSWER"),
            format!("{agent} talk {agent}+me"),
        ];
        assert_eq!(steps(&answered), expected);
        assert!(
            answered.talked() > Duration::from_millis(900),
            "{answered:?}"
        );
        assert!(answered.ended.unwrap() > answered.started);
        let caller = answered.channel(&format!("{};2", answered.id)).unwrap();
        assert_eq!(caller.caller_id_number.as_deref(), Some("200"));
        assert_eq!(caller.extension.as_deref(), Some("phone"));
        assert_eq!(answered.direction(), Some(Direction::Internal));

        assert_eq!(steps(&busy), ["me ring PJSIP/sipp-busy: BUSY"]);
        assert_eq!(busy.caller().unwrap().cause, Some(17));
        assert_eq!(
            steps(&unanswered),
            ["me ring Local/ringing@ami-test: NOANSWER"]
        );
        assert_eq!(unanswered.caller().unwrap().cause, Some(19));
        assert_eq!(
            steps(&abandoned),
            ["me ring Local/ringing@ami-test: CANCEL"]
        );
        assert!(abandoned.talked().is_zero());
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn call_has_the_trunks_and_its_direction() {
        let manager = connect().await;
        let mut live = follow(&manager).await;
        // It calls all the time, also before the connection.
        let is_inbound = |call: &Call| {
            let name = &call.caller().unwrap().name;
            call.is_complete && name.starts_with("PJSIP/sipp-call")
        };
        let (outbound, inbound) = tokio::join!(trace("trunks@trace"), ended(&mut live, is_inbound));
        let expected = [
            "me ring PJSIP/trunk-a: BUSY",
            "me ring PJSIP/trunk-b: ANSWER",
            "PJSIP/trunk-b talk PJSIP/trunk-b+me",
        ];
        assert_eq!(steps(&outbound), expected);
        let dialed: Vec<_> = outbound
            .steps
            .iter()
            .filter_map(|step| match &step.activity {
                Activity::Ring { dial_string, .. } => dial_string.as_deref(),
                _ => None,
            })
            // Without the one of `Originate`.
            .filter(|dialed| dialed.contains("@trunk-"))
            .collect();
        assert_eq!(dialed, ["5550100@trunk-a", "5550100@trunk-b"]);
        assert_eq!(outbound.direction(), Some(Direction::Outbound));
        assert_eq!(inbound.direction(), Some(Direction::Inbound));
        let caller = inbound.caller().unwrap();
        assert_eq!(caller.extension.as_deref(), Some("sipp-call"));
        assert!(caller.answered.is_some());
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn menus_have_what_the_caller_chose() {
        let manager = connect().await;
        let mut live = follow(&manager).await;
        // Each `w` is half a second. The first digit is wrong.
        let keys = [("ww9ww2ww3wwww", unique_id()), ("wwwwwwwwww", unique_id())];
        for (digits, id) in &keys {
            let call = Originate::to_application("Local/s@trace-menu/n", "SendDTMF", *digits);
            manager.send(call.channel_id(id)).await.unwrap();
        }
        let mut calls = Vec::new();
        while calls.len() < 2 {
            let ours = |call: &Call| keys.iter().any(|(_, id)| *id == call.id);
            calls.push(ended(&mut live, ours).await);
        }
        calls.sort_by_key(|call| call.id != keys[0].1);
        let expected = [
            "me menu trace-menu [9]: i",
            "me menu trace-menu [2]: 2",
            "me menu trace-submenu [3]: chosen-3",
            "me ring PJSIP/sipp-answer: ANSWER",
            "PJSIP/sipp-answer talk PJSIP/sipp-answer+me",
        ];
        assert_eq!(steps(&calls[0]), expected);
        // The time of the menu ended.
        assert_eq!(steps(&calls[1]), ["me menu trace-menu []: t"]);
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn queues_have_each_agent_with_every_strategy() {
        let abandoned = async {
            let manager = connect().await;
            let mut live = follow(&manager).await;
            let id = unique_id();
            let call = call_to(&id, "queue-trace-abandoned@trace");
            manager.send(call).await.unwrap();
            let twice = |call: &Call| steps(call).len() == 3;
            until(&mut live, &id, twice).await;
            manager.send(Hangup::new(&id)).await.unwrap();
            ended(&mut live, |call| call.id == id).await
        };
        let (two, timeout, rrmemory, leastrecent, ringall, abandoned) = tokio::join!(
            trace("queues@trace"),
            trace("timeout@trace"),
            trace("queue-trace-rrmemory@trace"),
            trace("queue-trace-leastrecent@trace"),
            trace("queue-trace-ringall@trace"),
            abandoned
        );
        let ringing = "me ring Local/ringing@ami-test";
        let answer = "me ring PJSIP/sipp-answer";
        let talk = "PJSIP/sipp-answer talk PJSIP/sipp-answer+me";
        let expected = [
            "me queue trace-unanswered: Some(Left)",
            &format!("{ringing} for trace-unanswered: NOANSWER"),
            "me queue trace-linear: Some(Answered)",
            &format!("{ringing} for trace-linear: NOANSWER"),
            &format!("{answer} for trace-linear: ANSWER"),
            talk,
        ];
        assert_eq!(steps(&two), expected);
        assert!(two.waited() > Duration::from_secs(3), "{two:?}");

        // There is nothing in the dialplan after the queue.
        let expected = [
            "me queue trace-timeout: Some(Left)",
            &format!("{ringing} for trace-timeout: NOANSWER"),
        ];
        assert_eq!(steps(&timeout), expected);

        // One after the other.
        let expected = [
            "me queue trace-rrmemory: Some(Answered)",
            &format!("{ringing} for trace-rrmemory: NOANSWER"),
            &format!("{answer} for trace-rrmemory: ANSWER"),
            talk,
        ];
        assert_eq!(steps(&rrmemory), expected);
        // All at once, and the server chooses the order.
        let mut ringall = steps(&ringall);
        ringall[1..3].sort();
        let expected = [
            "me queue trace-ringall: Some(Answered)",
            &format!("{ringing} for trace-ringall: CANCEL"),
            &format!("{answer} for trace-ringall: ANSWER"),
            talk,
        ];
        assert_eq!(ringall, expected);
        // The one that waited the longest, or the ones.
        let leastrecent = steps(&leastrecent);
        assert_eq!(leastrecent[0], "me queue trace-leastrecent: Some(Answered)");
        let count = |result: &str| {
            leastrecent
                .iter()
                .filter(|step| step.ends_with(result))
                .count()
        };
        assert_eq!(count(" for trace-leastrecent: ANSWER"), 1);
        assert_eq!(count(": ANSWER") + count(": CANCEL") + 2, leastrecent.len());

        let abandoned = steps(&abandoned);
        assert_eq!(abandoned[0], "me queue trace-abandoned: Some(Abandoned)");
        assert_eq!(abandoned.len(), 3, "{abandoned:?}");
    }

    /// The agents that rang in a queue, in order, and how it ended.
    fn agents_of(call: &Call) -> Vec<(&str, &RingStatus)> {
        let rings = call.steps.iter().filter_map(|step| match &step.activity {
            Activity::Ring {
                queue: Some(_),
                member_name,
                status,
                ..
            } => Some((member_name.as_deref()?, status.as_ref()?)),
            _ => None,
        });
        rings.collect()
    }

    /// Who answered each of these calls. Each one starts when the previous one ends, or
    /// `every` so often.
    async fn who_answers(queue: &str, calls: usize, every: Option<Duration>) -> Vec<String> {
        let manager = connect().await;
        let mut live = follow(&manager).await;
        let ids: Vec<_> = (0..calls).map(|_| unique_id()).collect();
        let place = format!("queue-{queue}@trace");
        let mut answered = HashMap::new();
        let originate = async |id: &String| {
            manager.send(call_to(id, &place)).await.unwrap();
        };
        if let Some(every) = every {
            let start = async {
                for id in &ids {
                    originate(id).await;
                    sleep(every).await;
                }
            };
            // At the same time, because the events do not wait.
            let read = async {
                while answered.len() < calls {
                    let call = ended(&mut live, |call| ids.contains(&call.id)).await;
                    answered.insert(call.id.clone(), call);
                }
            };
            tokio::join!(start, read);
        } else {
            for id in &ids {
                originate(id).await;
                let call = ended(&mut live, |call| call.id == *id).await;
                answered.insert(call.id.clone(), call);
            }
        }
        let agents = ids.iter().map(|id| match agents_of(&answered[id])[..] {
            [(agent, RingStatus::Answered)] => agent.to_string(),
            ref rings => panic!("{queue}: {rings:?}"),
        });
        agents.collect()
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn rrordered_queue_takes_turns_in_the_order_of_its_members() {
        let agents = who_answers("strategy-rrordered", 5, None).await;
        let order = ["one", "two", "three"];
        // A previous run can have left any of them as the next one.
        let first = order.iter().position(|agent| *agent == agents[0]).unwrap();
        let expected = order.iter().cycle().skip(first).take(5);
        assert!(expected.eq(agents.iter()), "{agents:?}");
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn fewestcalls_queue_calls_who_took_fewer_calls() {
        let queue = "strategy-fewestcalls";
        let manager = connect().await;
        manager.send(QueueReset::queue(queue)).await.unwrap();
        let others = ["Local/two@agents/n", "Local/three@agents/n"];
        for agent in others {
            let pause = QueuePause::pause(agent).queue(queue);
            manager.send(pause).await.unwrap();
        }
        assert_eq!(who_answers(queue, 2, None).await, ["one", "one"]);
        for agent in others {
            let resume = QueuePause::unpause(agent).queue(queue);
            manager.send(resume).await.unwrap();
        }
        // Until they have as many as the first one.
        let mut agents = who_answers(queue, 4, None).await;
        agents.sort();
        assert_eq!(agents, ["three", "three", "two", "two"]);
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn random_queue_has_no_order_but_follows_the_penalty() {
        let queue = "strategy-random";
        let manager = connect().await;
        let others = ["Local/one@agents/n", "Local/two@agents/n"];
        for agent in others {
            let pause = QueuePause::pause(agent).queue(queue);
            manager.send(pause).await.unwrap();
        }
        assert_eq!(who_answers(queue, 1, None).await, ["three"]);
        for agent in others {
            let resume = QueuePause::unpause(agent).queue(queue);
            manager.send(resume).await.unwrap();
        }
        // The chance of the same agent, or of turns, is one in 500 million.
        let agents = who_answers(queue, 31, Some(Duration::from_millis(100))).await;
        assert!(!agents.contains(&"three".to_string()), "{agents:?}");
        let repeats = agents.windows(2).filter(|pair| pair[0] == pair[1]).count();
        assert!(repeats > 0 && repeats < 30, "{agents:?}");
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn wrandom_queue_also_calls_who_has_a_penalty() {
        // One in four. The chance of none, or of only that one, is one in 30 million.
        let every = Some(Duration::from_millis(100));
        let agents = who_answers("strategy-wrandom", 60, every).await;
        for agent in ["one", "two"] {
            assert!(agents.contains(&agent.to_string()), "{agents:?}");
        }
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn queue_goes_on_with_another_agent_when_one_refuses() {
        let (fewestcalls, random, rrordered, wrandom) = tokio::join!(
            trace("queue-refused-fewestcalls@trace"),
            trace("queue-refused-random@trace"),
            trace("queue-refused-rrordered@trace"),
            trace("queue-refused-wrandom@trace")
        );
        // A queue says this of a channel that hangs up, also if its cause is that it is busy.
        let refused = ("refuses", &RingStatus::NoAnswer);
        let answered = ("one", &RingStatus::Answered);
        // The penalty says who is the first one.
        for call in [&fewestcalls, &random, &rrordered] {
            assert_eq!(agents_of(call), [refused, answered], "{call:#?}");
        }
        let agents = agents_of(&wrandom);
        assert!(
            agents == [refused, answered] || agents == [answered],
            "{agents:?}"
        );
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn blind_transfers_go_on_in_the_same_call() {
        let to = |channel: String, extension: &str, context: &str| {
            BlindTransfer::new(channel, extension).context(context)
        };
        // Refused until the agent enters the bridge too.
        let by_caller = talk_and("queue-trace-blind@trace", async |manager, _, call| {
            let transfer = to(name(call, "Local/queue"), "busy", "trace");
            manager.send(transfer).await.unwrap();
        });
        // To a menu, where the caller does not press anything.
        let by_agent = talk_and("queue-trace-agent@trace", async |manager, _, call| {
            let transfer = to(name(call, "PJSIP/sipp-answer"), "s", "trace-menu");
            manager.send(transfer).await.unwrap();
        });
        let failed = talk_and("queue-trace-failed@trace", async |manager, _, call| {
            let transfer = to(name(call, "PJSIP/sipp-answer"), "nobody", "trace");
            manager.send(transfer).await.unwrap();
        });
        let to_queue = talk_and("queue-trace-first@trace", async |manager, _, call| {
            let agent = name(call, "PJSIP/sipp-answer");
            let transfer = to(agent, "queue-trace-second", "trace");
            manager.send(transfer).await.unwrap();
        });
        let (by_caller, by_agent, failed, to_queue) =
            tokio::join!(by_caller, by_agent, failed, to_queue);
        let agent = "PJSIP/sipp-answer";
        let queue = |name: &str| {
            [
                format!("me queue {name}: Some(Answered)"),
                format!("me ring {agent} for {name}: ANSWER"),
                format!("{agent} talk {agent}+me"),
            ]
        };
        assert_eq!(steps(&by_caller)[..3], queue("trace-blind"));
        let expected = [
            "me blind PJSIP/sipp-answer to busy: Success",
            "PJSIP/sipp-answer ring PJSIP/sipp-busy: BUSY",
        ];
        assert_eq!(steps(&by_caller)[3..], expected);
        assert_eq!(steps(&by_agent)[..3], queue("trace-agent"));
        let expected = [
            "PJSIP/sipp-answer blind me to s: Success",
            "me menu trace-menu []: t",
        ];
        assert_eq!(steps(&by_agent)[3..], expected);
        assert_eq!(steps(&to_queue)[..3], queue("trace-first"));
        let transfer = format!("{agent} blind me to queue-trace-second: Success");
        assert_eq!(steps(&to_queue)[3], transfer);
        assert_eq!(steps(&to_queue)[4..], queue("trace-second"));
        // The server only finds later that the extension does not exist.
        assert_eq!(steps(&failed)[..3], queue("trace-failed"));
        assert_eq!(
            steps(&failed)[3..],
            [format!("{agent} blind me to nobody: Success")]
        );
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn phone_transfers_the_call() {
        let call = trace("queue-trace-phone@trace").await;
        let expected = [
            "me queue trace-phone: Some(Answered)",
            "me ring PJSIP/sipp-transfer for trace-phone: ANSWER",
            "PJSIP/sipp-transfer talk PJSIP/sipp-transfer+me",
            "PJSIP/sipp-transfer blind me to 7: Success",
        ];
        assert_eq!(steps(&call), expected);
        // The caller went on, without the agent.
        let agent = call
            .channels
            .iter()
            .find(|channel| channel.name.contains("transfer"));
        assert!(agent.unwrap().ended.unwrap() + Duration::from_secs(2) < call.ended.unwrap());
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn calls_in_a_conference_are_not_joined() {
        let manager = connect().await;
        let mut live = follow(&manager).await;
        let ids = [unique_id(), unique_id(), unique_id()];
        for id in &ids {
            manager.send(call_to(id, "conference@trace")).await.unwrap();
        }
        for _ in &ids {
            let call = ended(&mut live, |call| ids.contains(&call.id)).await;
            assert!(call.joined.is_empty(), "{call:?}");
            assert_eq!(steps(&call), ["me talk me"]);
            assert!(call.talked() > Duration::from_secs(1), "{call:?}");
        }
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn calls_of_a_logged_in_agent_are_not_joined() {
        let manager = connect().await;
        let mut live = follow(&manager).await;
        let login = unique_id();
        let agent = Originate::to_application("PJSIP/sipp-answer", "AgentLogin", "100,s");
        let agent = agent.channel_id(&login).wait_for_answer();
        manager.send(agent).await.unwrap();
        // The server does not give calls to the agent in the first seconds.
        let mut taken = 0;
        for _ in 0..12 {
            let id = unique_id();
            let call = Originate::to_application("Local/agent@trace/n", "Wait", "2");
            manager.send(call.channel_id(&id)).await.unwrap();
            let call = ended(&mut live, |call| call.id == id).await;
            assert!(call.joined.is_empty(), "{call:?}");
            if !steps(&call).is_empty() {
                assert_eq!(steps(&call), ["me talk me"]);
                taken += 1;
            }
            if taken == 2 {
                break;
            }
        }
        assert_eq!(taken, 2);
        let agent = live.state().call(&login).unwrap();
        assert_eq!((agent.channels.len(), agent.ended), (1, None));
        manager.send(Hangup::new(&login)).await.unwrap();
        ended(&mut live, |call| call.id == login).await;
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn attended_transfer_joins_the_target() {
        let call = talk_and("queue-trace-attended@trace", async |manager, live, call| {
            let caller = name(call, "Local/queue");
            let caller = caller.replace(";1", ";2");
            let transfer = Atxfer::new(&caller, "7").context("ami-test");
            manager.send(transfer).await.unwrap();
            // The channel only reads the digits when something arrives.
            let other_side = caller.replace(";2", ";1");
            let keep_reading = async {
                loop {
                    let text = ActionRequest::new("SendText")
                        .header("Channel", &other_side)
                        .header("Message", "x");
                    let _ = manager.send(text).await;
                    sleep(Duration::from_millis(100)).await;
                }
            };
            let consults = |call: &Call| {
                let steps = steps(call);
                steps.iter().filter(|step| step.contains(" talk ")).count() > 1
            };
            tokio::select! {
                () = until(live, &call.id, consults) => {}
                () = keep_reading => {}
            }
            // They talk about the call.
            sleep(Duration::from_millis(300)).await;
            manager.send(Hangup::new(&caller)).await.unwrap();
        });
        let call = call.await;
        let expected = [
            "me queue trace-attended: Some(Answered)",
            "me ring PJSIP/sipp-answer for trace-attended: ANSWER",
            "PJSIP/sipp-answer talk PJSIP/sipp-answer+me",
            "me hold",
            "Local/7@ami-test ring Local/7@ami-test: ANSWER",
            "Local/7@ami-test talk Local/7@ami-test+me",
            "PJSIP/sipp-answer talk Local/7@ami-test+PJSIP/sipp-answer",
            "me attended PJSIP/sipp-answer to -: Success",
        ];
        let mut found = steps(&call);
        println!("{found:#?}");
        let mut expected = expected.map(str::to_string);
        // The server has no order between the bridges, the calls and the transfer.
        found.sort();
        expected.sort();
        assert_eq!(found, expected);
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn pickup_joins_the_call_of_who_answers() {
        let manager = connect().await;
        let mut live = follow(&manager).await;
        let (id, other) = (unique_id(), unique_id());
        manager.send(call_to(&id, "ringing@trace")).await.unwrap();
        let rings = |call: &Call| steps(call).iter().any(|step| step.contains("ring Local"));
        until(&mut live, &id, rings).await;
        let call = live.state().call(&id).unwrap();
        let ringing = call
            .channels
            .iter()
            .find(|channel| channel.name.contains("ami-test"));
        let ringing = ringing.unwrap().name.replace(";2", ";1");
        let pickup = Originate::to_application("PJSIP/sipp-answer", "PickupChan", ringing);
        manager.send(pickup.channel_id(&other)).await.unwrap();
        let call = ended(&mut live, |call| call.id == id).await;
        assert_eq!(call.joined, [other]);
        let mut found = steps(&call);
        found.sort();
        let expected = [
            "PJSIP/sipp-answer pickup Local/ringing@ami-test",
            "PJSIP/sipp-answer ring PJSIP/sipp-answer: ANSWER",
            "me ring Local/ringing@ami-test: -",
            "me ring PJSIP/sipp-answer: ANSWER",
            "me talk PJSIP/sipp-answer+me",
        ];
        assert_eq!(found, expected);
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn call_with_a_loss_or_that_started_before_is_not_complete() {
        let proxy = Proxy::start().await;
        let builder = ResilientBuilder::new(proxy.resilient_options()).backoff(short_backoff());
        let server = connect().await;
        let ids = [unique_id(), unique_id(), unique_id()];
        let wait = |id: &str| {
            let call = Originate::to_application("PJSIP/sipp-answer", "Wait", "60");
            call.channel_id(id).wait_for_answer()
        };
        server.send(wait(&ids[0])).await.unwrap();
        let (manager, updates) = builder.connect_with_messages().await.unwrap();
        let mut live = Live::new(manager, updates).calls();
        until_change(&mut live, &Change::Ready).await;
        server.send(wait(&ids[1])).await.unwrap();
        let until_ready = |live: &Live<_>, id: &str| live.state().call(id).is_some();
        while !until_ready(&live, &ids[1]) {
            live.next().await.expect("ended");
        }

        proxy.set(Network::Down);
        until_change(&mut live, &Change::NotReady).await;
        server.send(Hangup::new(&ids[1])).await.unwrap();
        server.send(wait(&ids[2])).await.unwrap();
        proxy.set(Network::Up);
        let mut found = Vec::new();
        let read = async {
            while found.len() < 3 {
                match live.next().await.expect("ended") {
                    Change::Ready => {
                        for id in [&ids[0], &ids[2]] {
                            server.send(Hangup::new(id)).await.unwrap();
                        }
                    }
                    Change::CallEnded { call, .. } if ids.contains(&call.id) => found.push(call),
                    _ => {}
                }
            }
        };
        timeout(RECOVERY_TIMEOUT, read).await.expect("no end");
        for call in found {
            assert!(!call.is_complete, "{call:?}");
            // Nobody saw the end of this one.
            assert_eq!(call.ended.is_none(), call.id == ids[1], "{call:?}");
        }
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn customer_only_has_its_calls() {
        let manager = connect().await;
        let mut live = follow(&manager).await.tenant(Tenant::new("acme"));
        let ids = [unique_id(), unique_id()];
        for (id, phone) in ids.iter().zip(["PJSIP/beta-100", "PJSIP/acme-100"]) {
            let call = Originate::to_application(phone, "Wait", "2").channel_id(id);
            manager.send(call.wait_for_answer()).await.unwrap();
        }
        let read = async {
            loop {
                match live.next().await.expect("ended") {
                    Change::Call { id, .. } => assert_ne!(id, ids[0]),
                    Change::CallEnded { call, .. } => {
                        assert_ne!(call.id, ids[0]);
                        if call.id == ids[1] {
                            return;
                        }
                    }
                    _ => {}
                }
            }
        };
        timeout(EVENT_TIMEOUT, read).await.expect("no end");
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn busy_phone_is_only_known_by_its_hangup() {
        let manager = connect().await;
        let mut updates = manager.messages_stream().await;
        let id = unique_id();
        let call = Originate::to_application("PJSIP/sipp-busy", "Wait", "1");
        manager.send(call.channel_id(&id)).await.unwrap();
        let (mut cause, mut reason) = (None, None);
        wait_for_message(&mut updates, |message| {
            match Event::from(message) {
                Event::Hangup(event) if event.channel.uniqueid == id => cause = event.cause,
                Event::OriginateResponse(event) if event.uniqueid.as_ref() == Some(&id) => {
                    reason = event.reason;
                }
                _ => {}
            }
            cause.and(reason).map(|_| ())
        })
        .await;
        let cause = cause.map(HangupCause::from_number);
        assert_eq!(cause, Some(HangupCause::UserBusy));
        let reason = reason.map(OriginateReason::from_number);
        assert_eq!(reason, Some(OriginateReason::Failed));
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn dialplan_marks_the_call_with_its_events() {
        let manager = connect().await;
        let mut live = follow(&manager).await;
        let id = unique_id();
        let call = Originate::to_extension("PJSIP/sipp-answer", "trace", "marked");
        manager.send(call.channel_id(&id)).await.unwrap();
        let call = ended(&mut live, |call| call.id == id).await;
        assert_eq!(
            steps(&call),
            ["PJSIP/sipp-answer event Menu [Option=2, Customer=a b]"]
        );
        let cause = call.channels[0].cause.map(HangupCause::from_number);
        // Nobody hung up: the dialplan had nothing else to do.
        assert_eq!(cause, Some(HangupCause::NotDefined));
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn originated_call_is_recorded_and_spied() {
        let manager = connect().await;
        let mut live = follow(&manager).await;
        let (id, supervisor) = (unique_id(), unique_id());
        let call = Originate::to_extension("PJSIP/sipp-answer", "trace", "phone");
        manager
            .send(call.channel_id(&id).wait_for_answer())
            .await
            .unwrap();
        let file = format!("/tmp/{id}.wav");
        manager.send(MixMonitor::new(&id, file)).await.unwrap();
        let spy = Originate::to_spy("PJSIP/sipp-answer", &id, SpyMode::Listen);
        manager.send(spy.channel_id(&supervisor)).await.unwrap();
        let call = ended(&mut live, |call| call.id == id).await;
        let mut found = steps(&call);
        found.sort();
        let agent = "PJSIP/sipp-answer";
        let expected = [
            format!("{agent} recording"),
            format!("{agent} ring {agent}: ANSWER"),
            format!("{agent} spied by {supervisor}"),
            format!("{agent} talk {agent}+{agent}"),
        ];
        assert_eq!(found, expected);
        // The server called the first one.
        assert_eq!(call.caller().unwrap().uniqueid, id);
        assert!(call.channel(&supervisor).is_none());
    }
}

/// It runs alone, because it takes the whole server. See CONTRIBUTING.md.
mod volume {
    use super::live::until;
    use super::*;
    use asterisk_manager::actions::{Originate, Setvar};
    use asterisk_manager::live::{Activity, Call, Change, Live, RingStatus, Step};
    use std::collections::HashSet;
    use std::time::Instant;
    use tokio_stream::StreamExt;

    const CALLS: usize = 300;
    const KINDS: [&str; 5] = ["phone", "busy", "menu", "queue", "transfer"];

    /// What each kind of call has, besides its mark.
    fn check(call: &Call, kind: &str) {
        let count = |is_it: fn(&Activity) -> bool| {
            let steps = call.steps.iter();
            steps.filter(|step| is_it(&step.activity)).count()
        };
        let found = [
            count(|activity| matches!(activity, Activity::Menu { .. })),
            count(|activity| matches!(activity, Activity::Queue { .. })),
            count(|activity| matches!(activity, Activity::Transfer { .. })),
            count(|activity| {
                let busy = Some(RingStatus::Busy);
                matches!(activity, Activity::Ring { status, .. } if *status == busy)
            }),
        ];
        let expected = match kind {
            "phone" => [0, 0, 0, 0],
            "menu" => [1, 0, 0, 0],
            "queue" => [0, 1, 0, 0],
            "transfer" => [0, 0, 1, 0],
            _ => [0, 0, 0, 1],
        };
        assert_eq!(found, expected, "{kind}: {call:#?}");
        let talks = count(|activity| matches!(activity, Activity::Talk { .. }));
        let answered = ["phone", "queue", "transfer"].contains(&kind);
        assert_eq!(talks > 0, answered, "{kind}: {call:#?}");
    }

    /// The channels in a step.
    fn channels_of(step: &Step) -> Vec<&str> {
        let mut channels = vec![step.uniqueid.as_str()];
        match &step.activity {
            Activity::Ring { to, .. } => channels.push(to),
            Activity::Talk { participants, .. } => {
                channels.extend(participants.iter().map(|who| who.uniqueid.as_str()));
            }
            Activity::Transfer {
                transferee, target, ..
            } => channels.extend(
                [transferee, target]
                    .into_iter()
                    .flatten()
                    .map(String::as_str),
            ),
            _ => {}
        }
        channels
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn many_calls_at_once_have_only_their_own_steps() {
        let manager = connect().await;
        let received = Arc::new(AtomicUsize::new(0));
        let counter = received.clone();
        let updates = Box::pin(manager.messages_stream().await.map(move |update| {
            counter.fetch_add(1, Ordering::Relaxed);
            update
        }));
        let mut live = Live::new(manager.clone(), updates).calls();
        until(&mut live, &Change::Ready).await;
        let are_ready = |value: &str| Setvar::global("VOLUME_IS_READY", value);
        manager.send(are_ready("no")).await.unwrap();

        let ids: Vec<_> = (0..CALLS).map(|_| unique_id()).collect();
        let kinds: HashMap<_, _> = ids.iter().cloned().zip(KINDS.into_iter().cycle()).collect();
        let started = Instant::now();
        let originate = async {
            for id in &ids {
                let phone = format!("Local/{}@volume/n", kinds[id]);
                // The other side only waits.
                let call = Originate::to_application(phone, "Wait", "60").channel_id(id);
                manager.send(call).await.unwrap();
            }
        };
        let (mut marked, mut calls) = (HashSet::new(), Vec::new());
        let read = async {
            while calls.len() < CALLS {
                match live.next().await.expect("ended") {
                    Change::NotReady => panic!("events were lost, with {} calls", calls.len()),
                    Change::CallEnded { call, .. } if kinds.contains_key(&call.id) => {
                        assert_eq!(marked.len(), CALLS, "one ended before the others started");
                        calls.push(call);
                    }
                    Change::Call { id, .. } if kinds.contains_key(&id) => {
                        let is_mark =
                            |step: &Step| matches!(step.activity, Activity::UserEvent { .. });
                        let call = live.state().call(&id);
                        let is_marked = call.is_some_and(|call| call.steps.iter().any(is_mark));
                        if is_marked && marked.insert(id) && marked.len() == CALLS {
                            manager.send(are_ready("yes")).await.unwrap();
                        }
                    }
                    _ => {}
                }
            }
        };
        let both = async { tokio::join!(originate, read) };
        let result = timeout(Duration::from_secs(90), both).await;
        assert!(result.is_ok(), "some calls did not end");
        println!(
            "{CALLS} calls at once, over in {:?}: {} events",
            started.elapsed(),
            received.load(Ordering::Relaxed)
        );

        let ended: HashSet<_> = calls.iter().map(|call| call.id.as_str()).collect();
        assert_eq!(ended.len(), CALLS, "a call ended twice");
        let mut owners = HashMap::new();
        for call in &calls {
            assert!(call.is_complete && call.joined.is_empty(), "{call:#?}");
            for channel in &call.channels {
                let owner = owners.insert(channel.uniqueid.as_str(), call.id.as_str());
                assert_eq!(owner, None, "{} is in two calls", channel.name);
            }
            for uniqueid in call.steps.iter().flat_map(channels_of) {
                assert!(call.channel(uniqueid).is_some(), "{uniqueid}: {call:#?}");
            }
            let marks = call.steps.iter().filter_map(|step| match &step.activity {
                Activity::UserEvent { fields, .. } => Some(fields.clone()),
                _ => None,
            });
            let kind = kinds[&call.id];
            let mark = [("Call", call.id.as_str()), ("Kind", kind)];
            let mark = mark.map(|(name, value)| (name.to_string(), value.to_string()));
            assert_eq!(marks.collect::<Vec<_>>(), [mark.to_vec()]);
            check(call, kind);
        }
        let left = live
            .state()
            .calls()
            .filter(|call| kinds.contains_key(&call.id));
        assert_eq!(left.count(), 0);
    }
}

/// Two customers in the same server: `acme` and `beta`. See `acme-100` in pjsip.conf.
mod tenants {
    use super::*;
    use asterisk_manager::actions::*;
    use asterisk_manager::events::{Channel, Event};

    #[tokio::test]
    #[ignore = "needs an Asterisk server"]
    async fn filter_has_the_calls_the_queue_and_the_pauses_of_one_customer() {
        let acme = Tenant::new("acme");
        let mut manager = Manager::new().with_event_filter(acme.filter());
        let mut updates = manager.messages_stream().await;
        manager.connect_and_login(options()).await.unwrap();
        for tenant in ["beta", "acme"] {
            let tenant = Tenant::new(tenant);
            let name = |end: &str| format!("{}-{end}", tenant.id());
            let agent = format!("PJSIP/{}", name("100"));
            let call = Originate::to_application(&agent, "Wait", "1");
            manager.send(call).await.unwrap();
            let pause = QueuePause::pause(&agent).queue(name("sales"));
            manager.send(tenant.restrict(pause)).await.unwrap();
            let resume = QueuePause::unpause(&agent).queue(name("sales"));
            manager.send(tenant.restrict(resume)).await.unwrap();
        }
        let mut names = Vec::new();
        wait_for_message(&mut updates, |message| {
            assert_eq!(acme.owns(message), Some(true), "{message:?}");
            // Another test joins a channel of each customer, and this event names both.
            if message.get("Peer").is_none() {
                assert_ne!(Tenant::new("beta").owns(message), Some(true), "{message:?}");
            }
            names.push(message.name().to_string());
            let has = |name: &str| names.iter().any(|seen| seen == name);
            let last = [
                "Newchannel",
                "Hangup",
                "QueueMemberPause",
                "DeviceStateChange",
            ];
            last.into_iter().all(has).then_some(())
        })
        .await;
    }

    #[tokio::test]
    #[ignore = "needs an Asterisk server"]
    async fn filter_has_the_registrations_of_one_customer() {
        // The phone that registers has no `tenantid`, so this is by its name.
        let customer = Tenant::new("customer").prefix("sipp-reg");
        let mut manager = Manager::new().with_event_filter(customer.filter());
        let mut updates = manager.messages_stream().await;
        manager.connect_and_login(options()).await.unwrap();
        let mut names = Vec::new();
        wait_for_message(&mut updates, |message| {
            assert_eq!(customer.owns(message), Some(true), "{message:?}");
            names.push(message.name().to_string());
            let has = |name: &str| names.iter().any(|seen| seen == name);
            ["ContactStatus", "PeerStatus"]
                .into_iter()
                .all(has)
                .then_some(())
        })
        .await;
    }

    #[tokio::test]
    #[ignore = "needs an Asterisk server"]
    async fn action_on_another_customer_does_not_reach_the_server() {
        let manager = connect().await;
        let acme = Tenant::new("acme");
        let status = QueueStatus::new();
        let listed = manager.list(acme.restrict(status.clone().queue("acme-sales")));
        assert!(!listed.await.unwrap().is_empty());
        for action in [status.clone(), status.queue("beta-sales")] {
            let refused = manager.list(acme.restrict(action)).await;
            let is_refused = matches!(
                refused,
                Err(SendError::NotSent(AmiError::SerializeError(_)))
            );
            assert!(is_refused, "{refused:?}");
        }
    }

    /// The channel as it is when it ends.
    async fn ended(
        updates: &mut (impl Stream<Item = Update> + Unpin),
        select: impl Fn(&Channel) -> bool,
    ) -> Channel {
        wait_for_message(updates, |message| match message.into() {
            Event::Hangup(event) if select(&event.channel) => Some(event.channel),
            _ => None,
        })
        .await
    }

    /// The rules of the server that the documentation of `Tenant` relies on.
    #[tokio::test]
    #[ignore = "needs an Asterisk server"]
    async fn tenant_goes_to_the_local_channels_and_not_to_a_shared_line() {
        let manager = connect().await;
        for (extension, called, expected) in [
            ("local", "Local/answer@acme-internal-", Some("acme")),
            ("line", "PJSIP/shared-line-", None),
        ] {
            let mut updates = manager.messages_stream().await;
            let id = &unique_id();
            let channel = format!("Local/{extension}@acme-internal/n");
            let call = Originate::to_application(channel, "Wait", "1").channel_id(id);
            manager.send(call).await.unwrap();
            let ours = |channel: &Channel| channel.linkedid.as_ref() == Some(id);
            let is_called = |channel: &Channel| {
                let name = channel.name.as_str();
                ours(channel) && name.starts_with(called)
            };
            let channel = ended(&mut updates, is_called).await;
            assert_eq!(channel.tenant_id.as_deref(), expected, "{channel:?}");
        }
    }

    #[tokio::test]
    #[ignore = "needs an Asterisk server"]
    async fn joined_channels_keep_their_tenants() {
        let manager = connect().await;
        let mut updates = manager.messages_stream().await;
        // The first one has it from the endpoint, and the other one from the action.
        let ids = [unique_id(), unique_id()];
        let calls = ["PJSIP/acme-100", "PJSIP/shared-line"]
            .map(|phone| Originate::to_application(phone, "Wait", "20").wait_for_answer());
        let [first, second] = calls;
        manager.send(first.channel_id(&ids[0])).await.unwrap();
        let second = second.channel_id(&ids[1]).tenant("beta");
        manager.send(second).await.unwrap();
        let join = ActionRequest::new("Bridge").header("Channel1", &ids[0]);
        manager
            .send(join.header("Channel2", &ids[1]))
            .await
            .unwrap();
        manager.send(Hangup::new(&ids[1])).await.unwrap();

        let channel = ended(&mut updates, |channel| channel.uniqueid == ids[1]).await;
        assert_eq!(channel.linkedid.as_ref(), Some(&ids[0]));
        assert_eq!(channel.tenant_id.as_deref(), Some("beta"));
    }
}

mod typed_events {
    use super::*;
    use asterisk_manager::actions::{
        Atxfer, BlindTransfer, Hangup, Originate, QueueAdd, QueuePause, QueueRemove, Setvar,
        UserEvent,
    };
    use asterisk_manager::events::{Channel, Event};
    use std::time::SystemTime;

    /// Returns the first value that `select` extracts from the typed events.
    pub(super) async fn wait_for_event<T>(
        updates: &mut (impl Stream<Item = Update> + Unpin),
        mut select: impl FnMut(Event) -> Option<T>,
    ) -> T {
        wait_for_message(updates, |message| {
            let event = Event::from(message);
            // Every event of these names has what its type needs.
            let typed = [
                "Agent",
                "QueueCaller",
                "QueueMember",
                "Dial",
                "Bridge",
                "Newchannel",
                "Newstate",
                "NewConnectedLine",
                "Hangup",
                "Hold",
                "Unhold",
                "OriginateResponse",
                "Confbridge",
                "Parked",
                "UnParked",
                "Cdr",
                "CEL",
            ];
            // The ends of the lists.
            let is_end = [
                "ConfbridgeListComplete",
                "ConfbridgeListRoomsComplete",
                "ParkedCallsComplete",
            ]
            .contains(&message.name());
            let is_typed = typed.iter().any(|name| message.name().starts_with(name))
                && message.name() != "HangupRequest"
                && !is_end;
            assert!(!is_typed || event != Event::Other, "{message:?}");
            select(event)
        })
        .await
    }

    fn is(channel: &Option<Channel>, id: &str) -> bool {
        channel.as_ref().is_some_and(|c| c.uniqueid == id)
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn call_has_its_channels_and_its_bridge() {
        let manager = connect().await;
        let mut updates = manager.messages_stream().await;
        let id = &unique_id();
        // The channel of the queue calls the agent, and a bridge connects them.
        let call = Originate::to_application("Local/queue-bridged@ami-test/n", "Wait", "6")
            .channel_id(id)
            .caller_id("Sales <200>");
        let response = manager.send(call).await.unwrap();
        let caller = &format!("{id};2");

        // The result has no order with the other events: it can be the first.
        let mut created = None;
        let mut originated = None;
        let mut dialed = None;
        let mut entered = None;
        let mut left = None;
        wait_for_event(&mut updates, |event| {
            match event {
                Event::Newchannel(event) if event.channel.uniqueid == *id => {
                    created = Some(event.channel);
                }
                Event::OriginateResponse(event) if event.action_id == response.action_id => {
                    originated = Some(event);
                }
                Event::DialEnd(event) if is(&event.caller, caller) => dialed = Some(event),
                Event::BridgeEnter(event) if event.channel.uniqueid == *caller => {
                    entered = Some(event);
                }
                Event::BridgeLeave(event) if event.channel.uniqueid == *caller => {
                    left = Some(event);
                }
                _ => {}
            }
            let all = originated.is_some() && dialed.is_some() && left.is_some();
            all.then_some(())
        })
        .await;

        let created = created.unwrap();
        assert!(created.name.starts_with("Local/queue-bridged@ami-test"));
        // The variables of `channelvars`, in manager.conf.
        let variable = |name: &str| (name.to_string(), String::new());
        assert_eq!(created.variables, [variable("FOO"), variable("BAR")]);
        let originated = originated.unwrap();
        assert!(originated.success);
        assert_eq!(originated.uniqueid.as_ref(), Some(id));
        assert_eq!(originated.reason, Some(4));
        let dialed = dialed.unwrap();
        assert_eq!(dialed.status.as_deref(), Some("ANSWER"));
        assert!(dialed.destination.name.starts_with("PJSIP/sipp-answer-"));
        assert_eq!(dialed.destination.tenant_id.as_deref(), Some("acme"));
        let (entered, left) = (entered.unwrap().bridge, left.unwrap().bridge);
        assert_eq!(entered.uniqueid, left.uniqueid);
        assert!(entered.channel_count > left.channel_count);

        let hangup = wait_for_event(&mut updates, |event| match event {
            Event::Hangup(event) if event.channel.uniqueid == *caller => Some(event),
            _ => None,
        })
        .await;
        assert_eq!(hangup.cause, Some(16));
        assert_eq!(hangup.cause_description.as_deref(), Some("Normal Clearing"));
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn queue_events_have_the_caller_the_agent_and_the_times() {
        let manager = connect().await;
        let mut updates = manager.messages_stream().await;
        // One agent lets it ring for a second, and the other answers.
        let id = &unique_id();
        let call = Originate::to_application("Local/queue-timed@ami-test/n", "Wait", "4");
        manager.send(call.channel_id(id)).await.unwrap();
        let caller = &format!("{id};2");

        let joined = wait_for_event(&mut updates, |event| match event {
            Event::QueueCallerJoin(event) if event.caller.uniqueid == *caller => Some(event),
            _ => None,
        })
        .await;
        assert_eq!(joined.queue, "timed");
        assert!(joined.position >= Some(1) && joined.count >= joined.position);

        let missed = wait_for_event(&mut updates, |event| match event {
            Event::AgentRingNoAnswer(event) if is(&event.caller, caller) => Some(event),
            _ => None,
        })
        .await;
        assert_eq!(missed.interface, RINGING_AGENT);
        let ring_time = missed.ring_time.unwrap();
        let seconds = Duration::from_millis(900)..Duration::from_secs(4);
        assert!(seconds.contains(&ring_time), "{ring_time:?}");

        let answered = wait_for_event(&mut updates, |event| match event {
            Event::AgentConnect(event) if is(&event.caller, caller) => Some(event),
            _ => None,
        })
        .await;
        assert_eq!(answered.interface, ANSWERING_AGENT);
        let agent = answered.agent.unwrap();
        assert!(agent.name.starts_with("PJSIP/sipp-answer-"));
        let hold_time = answered.hold_time.unwrap();
        let seconds = Duration::from_secs(1)..Duration::from_secs(10);
        assert!(seconds.contains(&hold_time), "{hold_time:?}");
        assert!(answered.ring_time.unwrap() < Duration::from_secs(5));

        // The server may omit the channels, if they no longer exist.
        let completed = wait_for_event(&mut updates, |event| match event {
            Event::AgentComplete(event) if event.queue == "timed" => {
                let known = event.caller.as_ref().or(event.agent.as_ref());
                let ours = known.is_some_and(|c| [caller, &agent.uniqueid].contains(&&c.uniqueid));
                ours.then_some(event)
            }
            _ => None,
        })
        .await;
        assert_eq!(completed.interface, ANSWERING_AGENT);
        assert_eq!(completed.reason.as_deref(), Some("caller"));
        assert!(completed.talk_time.unwrap() < Duration::from_secs(10));
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn member_events_have_its_state() {
        let manager = connect().await;
        let mut updates = manager.messages_stream().await;
        let interface = &format!("Local/{}@ami-test", unique_id());
        let add = QueueAdd::new("members", interface)
            .penalty(3)
            .wrapup_time(Duration::from_secs(7));
        let before = SystemTime::now() - Duration::from_secs(60);
        manager.send(add).await.unwrap();
        let added = wait_for_event(&mut updates, |event| match event {
            Event::QueueMemberAdded(event) if event.interface == *interface => Some(event),
            _ => None,
        })
        .await;
        assert_eq!(added.membership.as_deref(), Some("dynamic"));
        assert_eq!(added.penalty, Some(3));
        assert_eq!(added.wrapup_time, Some(Duration::from_secs(7)));
        assert_eq!((added.paused, added.in_call), (Some(false), Some(false)));
        assert_eq!((added.last_call, added.last_pause), (None, None));
        assert!(added.login_time.unwrap() > before);

        let pause = QueuePause::pause(interface).reason("lunch");
        manager.send(pause).await.unwrap();
        let paused = wait_for_event(&mut updates, |event| match event {
            Event::QueueMemberPause(event) if event.interface == *interface => Some(event),
            _ => None,
        })
        .await;
        assert_eq!(paused.paused, Some(true));
        assert_eq!(paused.paused_reason.as_deref(), Some("lunch"));
        assert!(paused.last_pause.unwrap() > before);

        let penalty = ActionRequest::new("QueuePenalty")
            .header("Interface", interface)
            .header("Penalty", "5");
        manager.send(penalty).await.unwrap();
        let ring_in_use = ActionRequest::new("QueueMemberRingInUse")
            .header("Interface", interface)
            .header("RingInUse", "no");
        manager.send(ring_in_use).await.unwrap();
        let remove = QueueRemove::new("members", interface);
        manager.send(remove).await.unwrap();
        let mut penalty = None;
        let mut ring_in_use = None;
        wait_for_event(&mut updates, |event| {
            match event {
                Event::QueueMemberPenalty(event) if event.interface == *interface => {
                    penalty = event.penalty;
                }
                Event::QueueMemberRinginuse(event) if event.interface == *interface => {
                    ring_in_use = event.ring_in_use;
                }
                Event::QueueMemberRemoved(event) if event.interface == *interface => {
                    return Some(());
                }
                _ => {}
            }
            None
        })
        .await;
        assert_eq!((penalty, ring_in_use), (Some(5), Some(false)));
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn abandoned_caller_has_its_positions() {
        let manager = connect().await;
        let mut updates = manager.messages_stream().await;
        let id = &unique_id();
        let call = Originate::to_application("Local/queue-abandoned@ami-test/n", "Wait", "1");
        manager.send(call.channel_id(id)).await.unwrap();
        let caller = &format!("{id};2");
        let abandoned = wait_for_event(&mut updates, |event| match event {
            Event::QueueCallerAbandon(event) if event.caller.uniqueid == *caller => Some(event),
            _ => None,
        })
        .await;
        assert_eq!(abandoned.queue, "abandoned");
        assert!(abandoned.position >= Some(1));
        assert!(abandoned.original_position >= abandoned.position);
        assert!(abandoned.hold_time.unwrap() < Duration::from_secs(5));
    }

    /// Calls an agent through `extension`, and returns the channel that talks to it.
    async fn call_agent(
        manager: &Manager,
        updates: &mut (impl Stream<Item = Update> + Unpin),
        extension: &str,
    ) -> Channel {
        let id = &unique_id();
        let call = Originate::to_application(format!("Local/{extension}@ami-test/n"), "Wait", "9");
        manager.send(call.channel_id(id)).await.unwrap();
        let caller = &format!("{id};2");
        wait_for_event(updates, |event| match event {
            Event::BridgeEnter(event) if event.channel.uniqueid == *caller => Some(event),
            _ => None,
        })
        .await
        .channel
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn blind_transfer_has_both_channels() {
        let manager = connect().await;
        let mut updates = manager.messages_stream().await;
        let caller = call_agent(&manager, &mut updates, "queue-blind").await;
        // It is refused until the agent enters the bridge too.
        eventually("transfer the call", async || {
            let transfer = BlindTransfer::new(&caller.name, "7").context("ami-test");
            manager.send(transfer).await.is_ok()
        })
        .await;

        let transfer = wait_for_event(&mut updates, |event| match event {
            Event::BlindTransfer(event) if event.transferer.uniqueid == caller.uniqueid => {
                Some(event).filter(|event| event.result.as_deref() == Some("Success"))
            }
            _ => None,
        })
        .await;
        let transferee = transfer.transferee.unwrap();
        assert!(transferee.name.starts_with("PJSIP/sipp-answer-"));
        assert_eq!(transfer.context.as_deref(), Some("ami-test"));
        assert_eq!(transfer.extension.as_deref(), Some("7"));
        assert!(transfer.bridge.is_some());
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn attended_transfer_has_every_channel() {
        let manager = connect().await;
        let mut updates = manager.messages_stream().await;
        let caller = call_agent(&manager, &mut updates, "transfer").await;
        // Sends the code of the transfer, and calls the target.
        let transfer = Atxfer::new(&caller.name, "7").context("ami-test");
        manager.send(transfer).await.unwrap();

        // The channel only reads the digits when something arrives, and it has no audio.
        let other_side = caller.name.replace(";2", ";1");
        let keep_reading = async {
            loop {
                let text = ActionRequest::new("SendText")
                    .header("Channel", &other_side)
                    .header("Message", "x");
                let _ = manager.send(text).await;
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        // The target answered, and both are in another bridge.
        let mut holds = Vec::new();
        let mut second_bridge = None;
        let mut full_bridges = Vec::new();
        let talking = wait_for_event(&mut updates, |event| {
            match &event {
                Event::Hold(event) if event.channel.uniqueid == caller.uniqueid => holds.push(true),
                Event::Unhold(event) if event.channel.uniqueid == caller.uniqueid => {
                    holds.push(false);
                }
                _ => {}
            }
            if let Event::BridgeEnter(event) = event {
                if event.bridge.channel_count == Some(2) {
                    full_bridges.push(event.bridge.uniqueid.clone());
                }
                if event.channel.uniqueid == caller.uniqueid {
                    second_bridge = Some(event.bridge.uniqueid);
                }
            }
            let bridge = second_bridge.as_ref()?;
            full_bridges.contains(bridge).then_some(())
        });
        tokio::select! {
            () = talking => {}
            () = keep_reading => {}
        }
        // The agent waits while the caller calls the target.
        assert_eq!(holds.first(), Some(&true), "{holds:?}");
        // The transfer ends when the caller hangs up.
        manager.send(Hangup::new(&caller.name)).await.unwrap();

        // The server merges the bridges before the event of the transfer.
        let mut merges = Vec::new();
        let transfer = wait_for_event(&mut updates, |event| match event {
            Event::BridgeMerge(event) => {
                merges.push((event.to.uniqueid, event.from.uniqueid));
                None
            }
            Event::AttendedTransfer(event)
                if event.original_transferer.uniqueid == caller.uniqueid =>
            {
                Some(event)
            }
            _ => None,
        })
        .await;
        assert_eq!(transfer.result.as_deref(), Some("Success"));
        assert_eq!(transfer.second_transferer.uniqueid, caller.uniqueid);
        // The server omits it sometimes, because the caller hung up.
        if let Some(target) = transfer.target {
            assert!(target.name.starts_with("Local/7@ami-test"));
        }
        let transferee = transfer.transferee.unwrap();
        assert!(transferee.name.starts_with("PJSIP/sipp-answer-"));
        let original = transfer.original_bridge.unwrap().uniqueid;
        let second = transfer.second_bridge.unwrap().uniqueid;
        assert!(merges.contains(&(original, second)), "{merges:?}");
        assert_eq!(transfer.destination_type.as_deref(), Some("Bridge"));
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn names_and_variables_have_the_original_text() {
        let manager = connect().await;
        let mut updates = manager.messages_stream().await;
        let id = &unique_id();
        let name = "O'Brien? é";
        let json = r#"{"a":"b\\c?"}"#;
        let call = Originate::to_application("Local/answer@ami-test/n", "Wait", "1")
            .channel_id(id)
            .caller_id(format!("{name} <200>"))
            .variable("FOO", json);
        manager.send(call).await.unwrap();
        let channel = wait_for_event(&mut updates, |event| match event {
            Event::Hangup(event) if event.channel.uniqueid == *id => Some(event.channel),
            _ => None,
        })
        .await;
        assert_eq!(channel.caller_id_name.as_deref(), Some(name));
        assert_eq!(channel.caller_id_number.as_deref(), Some("200"));
        assert_eq!(channel.variables[0], ("FOO".to_string(), json.to_string()));
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn call_to_a_queue_has_an_event_for_each_step() {
        let manager = connect().await;
        let mut updates = manager.messages_stream().await;
        let id = &unique_id();
        let call = Originate::to_application("Local/queue-steps@ami-test/n", "Wait", "2");
        manager.send(call.channel_id(id)).await.unwrap();
        let caller = &format!("{id};2");

        let mut steps = std::collections::BTreeSet::new();
        let mut bridge = None;
        let search = wait_for_event(&mut updates, |event| {
            let step = match event {
                Event::Newstate(event) if event.channel.uniqueid == *caller => "Newstate",
                Event::NewConnectedLine(event) if event.channel.uniqueid == *caller => {
                    "NewConnectedLine"
                }
                Event::DialBegin(event) if is(&event.caller, caller) => {
                    assert_eq!(event.dial_string.as_deref(), Some(ANSWERING_AGENT));
                    assert_eq!(event.status, None);
                    "DialBegin"
                }
                Event::DialState(event) if is(&event.caller, caller) => {
                    assert_eq!(event.status.as_deref(), Some("RINGING"));
                    "DialState"
                }
                Event::AgentCalled(event) if is(&event.caller, caller) => {
                    assert!(event.agent.is_some());
                    "AgentCalled"
                }
                Event::QueueCallerLeave(event) if event.caller.uniqueid == *caller => {
                    assert_eq!(event.count, Some(0));
                    "QueueCallerLeave"
                }
                Event::QueueMemberStatus(event) if event.queue == "steps" => "QueueMemberStatus",
                Event::BridgeCreate(event) => {
                    assert_eq!(event.bridge.channel_count, Some(0));
                    "BridgeCreate"
                }
                Event::BridgeEnter(event) if event.channel.uniqueid == *caller => {
                    bridge = Some(event.bridge.uniqueid);
                    "BridgeEnter"
                }
                Event::BridgeDestroy(event) if bridge.as_ref() == Some(&event.bridge.uniqueid) => {
                    "BridgeDestroy"
                }
                _ => return None,
            };
            steps.insert(step);
            (steps.len() == 10).then_some(())
        });
        search.await;
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn queue_status_has_the_queue_its_members_and_its_callers() {
        let manager = connect().await;
        let mut updates = manager.messages_stream().await;
        let id = &unique_id();
        let call = Originate::to_application("Local/queue-listed@ami-test/n", "Wait", "6")
            .channel_id(id)
            .caller_id("O'Brien <200>");
        manager.send(call).await.unwrap();
        let caller = &format!("{id};2");
        wait_for_event(&mut updates, |event| match event {
            Event::QueueCallerJoin(event) if event.caller.uniqueid == *caller => Some(()),
            _ => None,
        })
        .await;
        tokio::time::sleep(Duration::from_millis(1100)).await;

        for action in ["QueueStatus", "QueueSummary"] {
            let request = ActionRequest::new(action).header("Queue", "listed");
            manager.send(request).await.unwrap();
        }
        let (mut queue, mut member, mut entry) = (None, None, None);
        let summary = wait_for_event(&mut updates, |event| match event {
            Event::QueueParams(event) => {
                queue = Some(event);
                None
            }
            Event::QueueMember(event) => {
                member = Some(event);
                None
            }
            Event::QueueEntry(event) => {
                entry = Some(event);
                None
            }
            Event::QueueSummary(event) => Some(event),
            _ => None,
        })
        .await;

        let queue = queue.unwrap();
        assert_eq!((queue.queue.as_str(), queue.callers), ("listed", Some(1)));
        assert_eq!(queue.strategy.as_deref(), Some("ringall"));
        assert_eq!((queue.max_callers, queue.weight), (None, Some(3)));
        assert_eq!(queue.service_level, Some(Duration::from_secs(60)));
        assert_eq!(queue.service_level_performance.unwrap().value(), 0.0);
        let member = member.unwrap();
        assert_eq!(member.interface, "Local/ringing@ami-test");
        assert_eq!(member.member_name.as_deref(), Some("Ana"));
        assert_eq!((member.penalty, member.paused), (Some(2), Some(false)));
        assert_eq!(member.membership.as_deref(), Some("static"));
        let entry = entry.unwrap();
        assert_eq!((&entry.uniqueid, entry.position), (caller, Some(1)));
        let wait = entry.wait.unwrap();
        assert!((1..5).contains(&wait.as_secs()), "{wait:?}");
        assert_eq!((summary.logged_in, summary.callers), (Some(1), Some(1)));
        assert!(summary.longest_hold_time >= Some(wait));
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn channel_has_its_steps_and_its_variables() {
        let manager = connect().await;
        let mut updates = manager.messages_stream().await;
        let id = &unique_id();
        let call = Originate::to_application("Local/answer@ami-test/n", "Wait", "9");
        manager.send(call.channel_id(id)).await.unwrap();
        let step = wait_for_event(&mut updates, |event| match event {
            // The dialplan runs in the other half of the channel.
            Event::Newexten(event) if event.channel.uniqueid == format!("{id};2") => {
                Some(event).filter(|event| event.channel.priority == Some(2))
            }
            _ => None,
        })
        .await;
        assert_eq!(step.application.as_deref(), Some("Wait"));
        assert_eq!(step.application_data.as_deref(), Some("3"));
        assert_eq!(step.channel.extension.as_deref(), Some("answer"));

        let value = r#"{"a":"O'Brien"}"#;
        let (name, global) = ("CUSTOMER", &unique_id());
        manager
            .send(Setvar::of_channel(id, name, value))
            .await
            .unwrap();
        manager.send(Setvar::global(global, value)).await.unwrap();
        let mut set = None;
        let set_global = wait_for_event(&mut updates, |event| match event {
            Event::VarSet(event) if event.name == name && is(&event.channel, id) => {
                set = Some(event);
                None
            }
            Event::VarSet(event) if event.name == *global => Some(event),
            _ => None,
        })
        .await;
        assert_eq!(set.unwrap().value, value);
        assert_eq!(
            (set_global.channel, set_global.value.as_str()),
            (None, value)
        );

        tokio::time::sleep(Duration::from_millis(1100)).await;
        manager
            .send(ActionRequest::new("CoreShowChannels"))
            .await
            .unwrap();
        let listed = wait_for_event(&mut updates, |event| match event {
            Event::CoreShowChannel(event) if event.channel.uniqueid == *id => Some(event),
            _ => None,
        })
        .await;
        assert_eq!(listed.application.as_deref(), Some("Wait"));
        let duration = listed.duration.unwrap();
        assert!((1..9).contains(&duration.as_secs()), "{duration:?}");

        manager.send(Hangup::new(id).cause(17)).await.unwrap();
        let request = wait_for_event(&mut updates, |event| match event {
            Event::HangupRequest(event) if event.channel.uniqueid == format!("{id};2") => {
                Some(event)
            }
            _ => None,
        })
        .await;
        assert_eq!(request.cause, Some(17));
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn devices_and_keys_have_their_state() {
        let manager = connect().await;
        let mut updates = manager.messages_stream().await;
        // A phone registers and another one calls every two seconds, and sends a key.
        let (mut peer, mut contact, mut key) = (None, None, None);
        wait_for_event(&mut updates, |event| {
            match event {
                Event::PeerStatus(event) => peer = Some(event),
                Event::ContactStatus(event) => contact = Some(event),
                Event::DTMFEnd(event) => key = Some(event),
                _ => {}
            }
            (peer.is_some() && contact.is_some() && key.is_some()).then_some(())
        })
        .await;
        let (peer, contact, key) = (peer.unwrap(), contact.unwrap(), key.unwrap());
        assert_eq!(peer.peer, "PJSIP/sipp-register");
        assert_eq!(peer.channel_type.as_deref(), Some("PJSIP"));
        assert!(peer.status.is_some());
        assert_eq!(contact.aor, "sipp-register");
        assert_eq!(contact.endpoint.as_deref(), Some("sipp-register"));
        assert!(contact.uri.unwrap().starts_with("sip:"));
        assert!(contact.status.is_some());
        assert!(key.digit.is_some() && key.duration.is_some());
        assert_eq!(key.direction.as_deref(), Some("Received"));

        // A call changes the state of the phone, and of the extension with its hint.
        let call = Originate::to_application("PJSIP/sipp-answer", "Wait", "1");
        manager.send(call).await.unwrap();
        // They have no order between them.
        let (mut device, mut extension) = (None, None);
        wait_for_event(&mut updates, |event| {
            match event {
                Event::DeviceStateChange(event) if event.device == "PJSIP/sipp-answer" => {
                    device = Some(event);
                }
                Event::ExtensionStatus(event) if event.extension == "hinted" => {
                    extension = Some(event);
                }
                _ => {}
            }
            (device.is_some() && extension.is_some()).then_some(())
        })
        .await;
        let extension = extension.unwrap();
        assert!(device.unwrap().state.is_some());
        assert_eq!(extension.context.as_deref(), Some("ami-test"));
        assert_eq!(extension.hint.as_deref(), Some("PJSIP/sipp-answer"));
        assert!(extension.status.is_some() && extension.status_description.is_some());
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn login_is_followed_by_the_uptime_of_the_server() {
        let mut manager = Manager::new();
        let mut updates = manager.messages_stream().await;
        manager.connect_and_login(options()).await.unwrap();
        let ready = wait_for_event(&mut updates, |event| match event {
            Event::FullyBooted(event) => Some(event),
            _ => None,
        })
        .await;
        assert!(ready.uptime.is_some() && ready.last_reload.is_some());

        let name = &unique_id();
        let request = UserEvent::new(name).field("Ticket", "7");
        // A field with this name is not the channel.
        let request = request.field("Uniqueid", "1.1").field("Ticket", "8");
        manager.send(request).await.unwrap();
        let sent = wait_for_event(&mut updates, |event| match event {
            Event::UserEvent(event) if event.name == *name => Some(event),
            _ => None,
        })
        .await;
        assert_eq!(sent.channel, None);
        let fields = sent.fields.iter();
        let fields = fields.map(|(name, value)| format!("{name}={value}"));
        let fields: Vec<_> = fields.collect();
        assert_eq!(fields, ["Ticket=7", "Uniqueid=1.1", "Ticket=8"]);
    }
}

#[cfg(feature = "tls")]
mod tls {
    use super::*;
    use asterisk_manager::TlsOptions;

    fn tls_port() -> u16 {
        let port = std::env::var("AMI_TEST_TLS_PORT").unwrap_or_else(|_| "5039".to_string());
        port.parse()
            .expect("AMI_TEST_TLS_PORT must be a port number")
    }

    fn tls_manager_options() -> ManagerOptions {
        ManagerOptions {
            port: tls_port(),
            ..options()
        }
    }

    /// Trusts the authority created with the image of the server.
    async fn test_authority() -> TlsOptions {
        let request = ActionRequest::new("Getvar").header("Variable", "TEST_CA");
        let response = connect().await.send(request).await.unwrap();
        let pem = response.fields["Value"]
            .as_str()
            .unwrap()
            .replace('|', "\n");
        TlsOptions::with_ca_pem(pem).unwrap()
    }

    async fn valid_tls() -> TlsOptions {
        test_authority().await.server_name("asterisk.test").unwrap()
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn tls_connection_carries_actions_and_events() {
        let mut manager = Manager::new().with_tls(valid_tls().await);
        manager
            .connect_and_login(tls_manager_options())
            .await
            .unwrap();
        let mut events = manager.all_events_stream().await;
        wait_until_events_flow(&mut events).await;

        let response = manager
            .send(ActionRequest::new("QueueStatus"))
            .await
            .unwrap();
        assert!(!collected_event_types(&response).is_empty());
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn tls_refuses_certificates_that_are_not_valid() {
        let unknown_authority = TlsOptions::with_system_roots()
            .unwrap()
            .server_name("asterisk.test")
            .unwrap();
        let another_name = test_authority().await.server_name("another.test").unwrap();
        // The certificate does not have the address of the server.
        let default_name = test_authority().await;

        for (tls, reason) in [
            (unknown_authority, "UnknownIssuer"),
            (another_name, "NotValidForName"),
            (default_name, "NotValidForName"),
        ] {
            let mut manager = Manager::new().with_tls(tls);
            let result = manager.connect_and_login(tls_manager_options()).await;
            match result {
                Err(AmiError::Io(e)) => assert!(format!("{e:?}").contains(reason), "{e:?}"),
                result => panic!("expected {reason}, got {result:?}"),
            }
        }
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn tls_is_used_to_reconnect() {
        let proxy = Proxy::start_for(tls_port()).await;
        let builder = ResilientBuilder::new(proxy.resilient_options())
            .tls(valid_tls().await)
            .backoff(short_backoff());
        let manager = builder.connect().await.unwrap();
        let mut events = Box::pin(builder.events_stream().await.unwrap());

        proxy.set(Network::Down);
        wait_for_connection_lost(&mut events).await;
        eventually("report the loss", async || {
            !manager.is_authenticated().await
        })
        .await;
        proxy.set(Network::Up);
        wait_until_events_flow(&mut events).await;
        eventually("reconnect", async || manager.is_authenticated().await).await;
        manager.send(ActionRequest::new("Ping")).await.unwrap();
    }

    #[tokio::test]
    #[ignore = "requires a running Asterisk server"]
    async fn tls_connection_closes() {
        let proxy = Proxy::start_for(tls_port()).await;
        let builder = ResilientBuilder::new(proxy.resilient_options()).tls(valid_tls().await);

        let manager = builder.connect().await.unwrap();
        manager.disconnect().await.unwrap();
        wait_until_closed(&proxy).await;

        drop(builder.connect().await.unwrap());
        wait_until_closed(&proxy).await;
    }
}
