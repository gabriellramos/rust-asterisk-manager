//! Integration tests against a real Asterisk server.
//!
//! They are ignored by default because they need the server described in
//! `tests/asterisk/docker-compose.yml`. To run them
//! (`CONTRIBUTING.md` has more options):
//!
//! ```sh
//! docker compose -f tests/asterisk/docker-compose.yml run --rm --build tests
//! ```

use asterisk_manager::resilient::{
    connect_resilient, connect_resilient_with_backoff, infinite_events_stream,
    infinite_events_stream_with_backoff, Backoff, ResilientMetrics, ResilientOptions,
};
use asterisk_manager::{
    ActionRequest, AmiAction, AmiError, AmiEvent, AmiResponse, Manager, ManagerOptions, SendError,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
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
        ["sipp-answer", "sipp-busy", "sipp-call", "sipp-register"]
    );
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
                    Self::forward(client, &mut state).await;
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
    async fn forward(mut client: TcpStream, state: &mut watch::Receiver<Network>) {
        let ManagerOptions { host, port, .. } = options();
        let mut server = TcpStream::connect((host, port)).await.unwrap();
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
async fn slow_reader_loses_only_what_does_not_fit() {
    // Large enough for the events that other tests cause meanwhile, and small
    // enough to not overflow the buffers of those tests.
    const BUFFER: usize = 256;
    const BURST: usize = 300;
    let options = ResilientOptions {
        manager_options: options(),
        buffer_size: BUFFER,
        ..Default::default()
    };
    let mut events = Box::pin(infinite_events_stream(options).await.unwrap());
    wait_until_events_flow(&mut events).await;
    let name = unique_id();
    send_burst(&name, BURST).await;

    let kept: Vec<_> = timeout(EVENT_TIMEOUT, events.as_mut().take(BUFFER).collect())
        .await
        .expect("the events in the buffer did not arrive");
    let numbers: Vec<_> = kept
        .iter()
        .filter_map(|event| burst_number(event.as_ref().unwrap(), &name))
        .collect();
    let first = BURST + 1 - numbers.len();
    assert!(first > 1, "nothing was lost");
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
