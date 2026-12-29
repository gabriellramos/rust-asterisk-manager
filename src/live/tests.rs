use super::*;
use crate::tests::{answer_actions, fake_server, read_action, serve_actions};
use crate::{AmiError, AmiMessage, Tenant};
use tokio::io::AsyncWriteExt;

fn message(text: &str) -> AmiMessage {
    AmiMessage::parse(&format!("{}\r\n", text.replace('|', "\r\n")))
}

/// Applies the events in order, and returns what changed.
fn apply(state: &mut State, events: &[&str]) -> Vec<Change> {
    let mut changes = VecDeque::new();
    for event in events {
        state.apply(&message(&format!("Event: {event}")), &mut changes);
    }
    changes.into()
}

fn queue_changed(name: &str) -> Change {
    let name = name.to_string();
    Change::Queue { name }
}

fn channel_changed(uniqueid: &str) -> Change {
    let uniqueid = uniqueid.to_string();
    Change::Channel { uniqueid }
}

fn phone_changed(endpoint: &str) -> Change {
    let endpoint = endpoint.to_string();
    Change::Phone { endpoint }
}

fn asked(parts: &[Part]) -> State {
    let mut state = State::default();
    for part in parts {
        state.keep(*part);
        state.expect(*part, format!("{part:?}"));
    }
    state
}

fn callers(state: &State, queue: &str) -> Vec<String> {
    let callers = state.queue(queue).unwrap().callers.iter();
    callers.map(|caller| caller.uniqueid.clone()).collect()
}

const CHANNEL: &str = "Channel: PJSIP/1-01|Uniqueid: 1.1|ChannelState: 6";
const MEMBER: &str = "Queue: a|Location: PJSIP/1|Name: Ana|Status: 1|Paused: 0";
const END: &str = "QueueStatusComplete|ActionID: Queues";

#[test]
fn test_state_is_ready_when_every_answer_ends() {
    let mut state = asked(&[Part::Queues, Part::Channels, Part::Phones]);
    assert!(!state.is_ready());
    let member = format!("QueueMember|ActionID: Queues|{MEMBER}");
    let entry = "QueueEntry|ActionID: Queues|Queue: a|Position: 1|Channel: c|Uniqueid: 9|Wait: 3";
    let queue = "QueueParams|ActionID: Queues|Queue: a";
    let changes = apply(&mut state, &[queue, &member, entry, END]);
    assert_eq!(changes, vec![queue_changed("a"); 3]);
    let waited = state.queue("a").unwrap().callers[0].since.elapsed();
    assert!(waited >= Duration::from_secs(3), "{waited:?}");

    let show = format!("CoreShowChannel|{CHANNEL}|BridgeId: b|Application: Queue");
    let changes = apply(
        &mut state,
        &[
            &show,
            "CoreShowChannelsComplete|ActionID: Channels",
            "EndpointList|ObjectName: 1|DeviceState: In use|Contacts: 1/sip:1@10.0.0.1,",
            "EndpointListComplete|ActionID: Phones",
        ],
    );
    let expected = [channel_changed("1.1"), phone_changed("1"), Change::Ready];
    assert_eq!(changes, expected);
    assert!(state.is_ready());
    let bridge: Vec<_> = state
        .channels_in_bridge("b")
        .map(|live| &live.channel.name)
        .collect();
    assert_eq!(bridge, ["PJSIP/1-01"]);
    let phone = state.phone("1").unwrap();
    assert_eq!(phone.state, DeviceState::InUse);
    assert_eq!(phone.contacts[0].uri, "sip:1@10.0.0.1");
}

#[test]
fn test_what_the_answer_does_not_have_is_removed() {
    let mut state = asked(&[Part::Queues, Part::Channels, Part::Phones]);
    let (added, new) = (
        "QueueMemberAdded|Queue: a|Interface: PJSIP/2",
        format!("Newchannel|{CHANNEL}"),
    );
    let events = [
        "QueueParams|Queue: a",
        "QueueParams|Queue: b",
        added,
        "QueueCallerJoin|Queue: a|Position: 1|Channel: c|Uniqueid: 9",
        &new,
        "EndpointList|ObjectName: 1",
        "QueueStatusComplete|ActionID: Queues",
        "CoreShowChannelsComplete|ActionID: Channels",
        "EndpointListComplete|ActionID: Phones",
    ];
    assert_eq!(apply(&mut state, &events).last(), Some(&Change::Ready));

    // Only the queue `a` is still there, without anybody.
    state.want();
    for part in state.to_ask() {
        state.expect(part, format!("{part:?}"));
    }
    let events = [
        "QueueParams|Queue: a",
        END,
        "CoreShowChannelsComplete|ActionID: Channels",
        "EndpointListComplete|ActionID: Phones",
    ];
    let expected = [
        queue_changed("a"),
        queue_changed("b"),
        channel_changed("1.1"),
        phone_changed("1"),
        Change::Ready,
    ];
    assert_eq!(apply(&mut state, &events), expected);
    let queue = state.queue("a").unwrap();
    assert!(queue.members.is_empty() && queue.callers.is_empty());
    assert_eq!((state.queues().count(), state.channels().count()), (1, 0));
    assert!(state.is_ready());
}

#[test]
fn test_events_from_before_the_answer_do_not_change_it() {
    let mut state = asked(&[Part::Queues]);
    let join = "QueueCallerJoin|Queue: a|Position: 1|Channel: c|Uniqueid: 1";
    let leave = "QueueCallerLeave|Queue: a|Channel: c|Uniqueid: 1";
    let entry = "QueueEntry|Queue: a|Position: 1|Channel: d|Uniqueid: 2";
    // The first caller had left before the answer, and its events come after it.
    apply(
        &mut state,
        &["QueueParams|Queue: a", entry, END, join, leave],
    );
    assert_eq!(callers(&state, "a"), ["2"]);
    // The answer and the event are of the same caller.
    let again = "QueueCallerJoin|Queue: a|Position: 1|Channel: d|Uniqueid: 2";
    assert_eq!(apply(&mut state, &[again, again]), []);
    assert_eq!(callers(&state, "a"), ["2"]);
}

#[test]
fn test_callers_have_the_order_of_the_queue() {
    let mut state = asked(&[Part::Queues]);
    let join = |position: u32, id: u32| {
        format!("QueueCallerJoin|Queue: a|Position: {position}|Channel: c|Uniqueid: {id}")
    };
    // The third one has a higher priority.
    apply(&mut state, &[&join(1, 1), &join(2, 2), &join(1, 3)]);
    assert_eq!(callers(&state, "a"), ["3", "1", "2"]);
    apply(
        &mut state,
        &["QueueCallerLeave|Queue: a|Channel: c|Uniqueid: 1"],
    );
    assert_eq!(callers(&state, "a"), ["3", "2"]);
}

#[test]
fn test_member_keeps_what_the_answer_does_not_have() {
    let mut state = asked(&[Part::Queues]);
    let changed = "QueueMemberRinginuse|Queue: a|Interface: PJSIP/1|Ringinuse: 0";
    apply(&mut state, &[changed, &format!("QueueMember|{MEMBER}")]);
    let member = &state.queue("a").unwrap().members["PJSIP/1"];
    assert_eq!(member.ring_in_use, Some(false));
    assert_eq!(member.member_name.as_deref(), Some("Ana"));
    let removed = "QueueMemberRemoved|Queue: a|Interface: PJSIP/1";
    assert_eq!(apply(&mut state, &[removed, removed]).len(), 1);
    assert!(state.queue("a").unwrap().members.is_empty());
}

#[test]
fn test_answer_to_another_question_removes_nothing() {
    let mut state = asked(&[Part::Queues]);
    apply(
        &mut state,
        &["QueueParams|Queue: a", "QueueParams|Queue: b", END],
    );
    // The application asks for one queue by itself.
    let other = "QueueStatusComplete|ActionID: mine";
    assert_eq!(apply(&mut state, &["QueueParams|Queue: a", other]), []);
    assert_eq!(state.queues().count(), 2);
}

#[test]
fn test_channel_that_ended_does_not_come_back() {
    let mut state = asked(&[Part::Channels]);
    let event = |name: &str, more: &str| format!("{name}|{CHANNEL}|{more}");
    let events = [
        event("Newchannel", ""),
        event("Newexten", "Application: Dial|AppData: PJSIP/2"),
        event("BridgeEnter", "BridgeUniqueid: b"),
        event("BridgeLeave", "BridgeUniqueid: a"),
    ];
    let events: Vec<_> = events.iter().map(String::as_str).collect();
    assert_eq!(apply(&mut state, &events).len(), 3);
    let live = state.channel("1.1").unwrap();
    assert_eq!(live.application.as_deref(), Some("Dial"));
    assert_eq!(live.bridge_uniqueid.as_deref(), Some("b"));

    let late = event("Newstate", "");
    let changes = apply(&mut state, &[&event("Hangup", "Cause: 16"), &late]);
    assert_eq!(changes, [channel_changed("1.1")]);
    assert!(state.channel("1.1").is_none());
}

#[test]
fn test_phone_follows_its_registrations_and_its_state() {
    let mut state = asked(&[Part::Phones]);
    let contact = |status: &str| {
        let more = "RoundtripUsec: 1500|URI: sip:1@10.0.0.1|AOR: 1|EndpointName: 1";
        format!("ContactStatus|ContactStatus: {status}|{more}")
    };
    let list = "EndpointList|ObjectName: 1|DeviceState: Unavailable";
    apply(&mut state, &[list, &contact("Reachable")]);
    let phone = state.phone("1").unwrap();
    assert_eq!(phone.contacts[0].status.as_deref(), Some("Reachable"));
    assert_eq!(
        phone.contacts[0].round_trip,
        Some(Duration::from_micros(1500))
    );
    // The answer does not have the status, which is still known.
    let list = "EndpointList|ObjectName: 1|DeviceState: Unavailable|Contacts: 1/sip:1@10.0.0.1,";
    assert_eq!(apply(&mut state, &[list]), []);

    let device = "DeviceStateChange|Device: PJSIP/1|State: RINGING";
    // A device that is not an endpoint does not become one.
    let other = "DeviceStateChange|Device: PJSIP/none|State: INVALID";
    let changes = apply(&mut state, &[device, other, &contact("Removed")]);
    assert_eq!(changes, vec![phone_changed("1"); 2]);
    let phone = state.phone("1").unwrap();
    assert_eq!(
        (phone.state, phone.contacts.len()),
        (DeviceState::Ringing, 0)
    );
}

#[test]
fn test_loss_keeps_what_was_known_and_says_it() {
    let mut state = asked(&[Part::Queues]);
    apply(&mut state, &["QueueParams|Queue: a", END]);
    let mut changes = VecDeque::new();
    state.lose(&mut changes);
    state.lose(&mut changes);
    // Each loss is told.
    assert_eq!(changes, [Change::NotReady, Change::NotReady]);
    assert!(!state.is_ready() && state.queue("a").is_some());
    // The end of an answer from before the loss.
    assert_eq!(apply(&mut state, &[END]), []);
    assert!(!state.is_ready());
}

#[test]
fn test_every_state_of_a_device_has_its_number_and_its_words() {
    let texts = [
        ("Unknown", "UNKNOWN"),
        ("Not in use", "NOT_INUSE"),
        ("In use", "INUSE"),
        ("Busy", "BUSY"),
        ("Invalid", "INVALID"),
        ("Unavailable", "UNAVAILABLE"),
        ("Ringing", "RINGING"),
        ("Ring+Inuse", "RINGINUSE"),
        ("On Hold", "ONHOLD"),
    ];
    for (number, (list, event)) in (0..).zip(texts) {
        let mut state = asked(&[Part::Phones]);
        for text in [
            format!("EndpointList|ObjectName: 1|DeviceState: {list}"),
            format!("DeviceStateChange|Device: PJSIP/1|State: {event}"),
        ] {
            apply(&mut state, &[&text]);
            let found = state.phone("1").unwrap().state;
            assert_eq!(found, DeviceState::from_number(number), "{text}");
        }
    }
    assert_eq!(DeviceState::from_number(9), DeviceState::Unknown);
}

/// Answers the next question, with these events and its end.
async fn answer_question(
    server: &mut tokio::io::BufReader<tokio::net::TcpStream>,
    end: &str,
    events: &str,
) {
    let (_, id) = read_action(server).await.expect("no question");
    let id = id.trim_end();
    let events: String = events
        .split_whitespace()
        .map(|queue| format!("Event: QueueParams\r\nActionID: {id}\r\nQueue: {queue}\r\n\r\n"))
        .collect();
    let text = format!(
        "Response: Success\r\nEventList: start\r\nActionID: {id}\r\n\r\n{events}\
         Event: {end}\r\nEventList: Complete\r\nActionID: {id}\r\n\r\n"
    );
    server.write_all(text.as_bytes()).await.unwrap();
}

async fn until<S: Stream<Item = Update> + Unpin>(live: &mut Live<S>, last: &Change) -> Vec<Change> {
    let mut changes = Vec::new();
    while changes.last() != Some(last) {
        let next = tokio::time::timeout(Duration::from_secs(10), live.next());
        changes.push(next.await.expect("nothing changed").unwrap());
    }
    changes
}

#[tokio::test]
async fn test_state_is_asked_after_each_connection() {
    let (listener, options) = fake_server().await;
    let mut manager = Manager::new();
    let updates = Box::pin(manager.messages_stream().await);
    let mut live = Live::new(manager.clone(), updates).queues();
    for (queues, count) in [("a b", 2), ("b", 1)] {
        let (login, (_, mut server)) = tokio::join!(
            manager.connect_and_login(options.clone()),
            serve_actions(&listener, 1, |_| "Success")
        );
        login.unwrap();
        let (changes, ()) = tokio::join!(
            until(&mut live, &Change::Ready),
            answer_question(&mut server, "QueueStatusComplete", queues)
        );
        assert_eq!(
            changes.contains(&Change::NotReady),
            count == 1,
            "{changes:?}"
        );
        assert_eq!(live.state().queues().count(), count);
        // It asks only once.
        let more = tokio::time::timeout(Duration::from_millis(200), live.next());
        assert!(more.await.is_err());
    }
}

#[tokio::test]
async fn test_refused_part_is_told_and_is_not_ready() {
    let (listener, options) = fake_server().await;
    let mut manager = Manager::new();
    let updates = Box::pin(manager.messages_stream().await);
    let mut live = Live::new(manager.clone(), updates).queues().phones();
    let (login, (_, mut server)) = tokio::join!(
        manager.connect_and_login(options),
        serve_actions(&listener, 1, |_| "Success")
    );
    login.unwrap();
    let respond = |action: &str| match action.starts_with("Action: QueueStatus") {
        true => "Error\r\nMessage: Permission denied",
        false => "Error\r\nMessage: No endpoints found",
    };
    let refused = Change::Refused {
        part: Part::Queues,
        message: "Permission denied".to_string(),
    };
    let (changes, _) = tokio::join!(
        until(&mut live, &refused),
        answer_actions(&mut server, 2, respond)
    );
    assert_eq!(changes.last(), Some(&refused));
    let more = tokio::time::timeout(Duration::from_millis(300), live.next());
    assert!(more.await.is_err());
    assert!(!live.state().is_ready());
}

#[tokio::test(start_paused = true)]
async fn test_lost_events_ask_again_after_a_pause() {
    let updates = [Update::Missed(1), Update::Missed(1)];
    let updates = tokio_stream::iter(updates).chain(tokio_stream::pending());
    let mut live = Live::new(Manager::new(), Box::pin(updates)).queues();
    for _ in 0..2 {
        assert_eq!(live.next().await, Some(Change::NotReady));
    }
    // Without a connection, each question fails, and is asked again.
    let start = Instant::now();
    for (wait, asked_after) in [
        (PAUSE - Duration::from_secs(1), Duration::ZERO),
        (Duration::from_secs(2), PAUSE),
        (PAUSE, PAUSE * 2),
    ] {
        assert!(tokio::time::timeout(wait, live.next()).await.is_err());
        let asked_after = asked_after..asked_after + Duration::from_millis(100);
        let asked_at = live.asked_at.unwrap() - start;
        assert!(asked_after.contains(&asked_at), "{asked_at:?}");
    }
}

#[tokio::test]
async fn test_only_the_answer_to_the_last_question_counts() {
    let mut live = Live::new(Manager::new(), tokio_stream::pending::<Update>()).phones();
    live.state.expect(Part::Phones, "old".to_string());
    apply(&mut live.state, &["EndpointList|ObjectName: 1"]);
    live.state.expect(Part::Phones, "new".to_string());
    let refused = |id: &str, message: &str| {
        let mut response = serde_json::json!({"Response": "Error"});
        response["Message"] = message.into();
        let response = serde_json::from_value(response).unwrap();
        Ok((Part::Phones, id.to_string(), SendError::Refused(response)))
    };
    live.read_answer(refused("old", "No endpoints found"));
    assert!(live.changes.is_empty() && !live.state.is_ready());
    // The phone is only in the old answer.
    live.read_answer(refused("new", "No endpoints found"));
    assert_eq!(live.changes, [phone_changed("1"), Change::Ready]);

    live.changes.clear();
    live.state.expect(Part::Phones, "last".to_string());
    let message = "Permission denied".to_string();
    let part = Part::Phones;
    live.read_answer(refused("last", &message));
    // What was known is still right.
    assert_eq!(live.changes, [Change::Refused { part, message }]);
    assert!(live.state.is_ready());
}

#[test]
fn test_late_join_does_not_move_a_caller() {
    let mut state = asked(&[Part::Queues]);
    let entry = |position: u32, id: u32| {
        format!("QueueEntry|Queue: a|Position: {position}|Channel: c|Uniqueid: {id}")
    };
    // 4 came last, with a higher priority. The events of 3 and 4 come after the answer.
    let answer = [entry(1, 4), entry(2, 1), entry(3, 2), entry(4, 3)];
    for text in &answer {
        apply(&mut state, &[text]);
    }
    let late = [
        "QueueCallerJoin|Queue: a|Position: 3|Channel: c|Uniqueid: 3",
        "QueueCallerJoin|Queue: a|Position: 1|Channel: c|Uniqueid: 4",
    ];
    assert_eq!(apply(&mut state, &late), []);
    assert_eq!(callers(&state, "a"), ["4", "1", "2", "3"]);
}

#[test]
fn test_state_of_a_tenant_has_nothing_of_the_others() {
    let mut state = asked(&[Part::Queues, Part::Channels, Part::Phones]);
    state.restrict_to(Tenant::new("acme"));
    let events = [
        "QueueParams|Queue: acme-a",
        "QueueParams|Queue: beta-a",
        "QueueEntry|Queue: beta-a|Position: 1|Channel: c|Uniqueid: 1",
        "CoreShowChannel|Channel: PJSIP/acme-1-01|Uniqueid: 1.1",
        "CoreShowChannel|Channel: PJSIP/beta-1-01|Uniqueid: 1.2",
        "Newchannel|Channel: PJSIP/line-01|Uniqueid: 1.3",
        "EndpointList|ObjectName: acme-1",
        "EndpointList|ObjectName: beta-1",
        END,
        "CoreShowChannelsComplete|ActionID: Channels",
        "EndpointListComplete|ActionID: Phones",
    ];
    let expected = [
        queue_changed("acme-a"),
        channel_changed("1.1"),
        phone_changed("acme-1"),
        Change::Ready,
    ];
    assert_eq!(apply(&mut state, &events), expected);
    // The dialplan says later whose the call of a shared line is.
    let step = "Newexten|Channel: PJSIP/line-01|Uniqueid: 1.3|Tenantid: acme|Application: Queue";
    assert_eq!(apply(&mut state, &[step]), [channel_changed("1.3")]);
    let step = state.channel("1.3").unwrap().application.as_deref();
    assert_eq!(step, Some("Queue"));
}

#[tokio::test(start_paused = true)]
async fn test_refused_part_is_asked_again() {
    let mut live = Live::new(Manager::new(), tokio_stream::pending::<Update>());
    live = live.queues().phones();
    live.ask_at = None;
    live.asked_at = Some(Instant::now());
    for part in [Part::Queues, Part::Phones] {
        live.state.expect(part, "id".to_string());
    }
    // The server is starting, and does not have the module of the queues yet.
    let response = serde_json::json!({"Response": "Error", "Message": "Invalid/unknown command"});
    let refused = |part, id: &str| {
        let response = serde_json::from_value(response.clone()).unwrap();
        Ok((part, id.to_string(), SendError::Refused(response)))
    };
    live.read_answer(refused(Part::Queues, "id"));
    apply(&mut live.state, &["EndpointListComplete|ActionID: id"]);
    assert!(live.ask_at.unwrap() > Instant::now());
    assert_eq!(live.state.to_ask(), [Part::Queues]);
    // The same reason is told once.
    live.state.expect(Part::Queues, "id".to_string());
    live.read_answer(refused(Part::Queues, "id"));
    assert_eq!(live.changes.len(), 1);
    // When it says that it has everything, it is asked at once.
    live.read(Update::Message(message("Event: FullyBooted")));
    assert!(live.ask_at.unwrap() <= Instant::now());
}

#[test]
fn test_refresh_tells_when_it_ends() {
    let mut state = asked(&[Part::Queues]);
    assert_eq!(apply(&mut state, &[END]), [Change::Ready]);
    state.expect(Part::Queues, "again".to_string());
    assert!(state.is_ready());
    let end = "QueueStatusComplete|ActionID: again";
    assert_eq!(apply(&mut state, &[end]), [Change::Ready]);
}

#[tokio::test]
async fn test_question_is_asked_also_when_updates_never_stop() {
    let update = Update::Message(message("Event: VarSet"));
    let mut left = 10;
    let updates = std::iter::from_fn(move || {
        left -= 1;
        (left >= 0).then(|| update.clone())
    });
    let mut live = Live::new(Manager::new(), tokio_stream::iter(updates)).queues();
    live.ask_at = Some(Instant::now() - Duration::from_secs(2));
    assert_eq!(live.next().await, None);
    assert!(live.asked_at.is_some());
}

#[test]
fn test_change_of_the_order_is_told() {
    let mut state = asked(&[Part::Queues]);
    let entry = |position: u32, id: u32| {
        format!("QueueEntry|Queue: a|Position: {position}|Channel: c|Uniqueid: {id}")
    };
    apply(&mut state, &[&entry(1, 1), &entry(2, 2)]);
    // Nobody came or left, but a priority changed.
    let changes = apply(&mut state, &[&entry(1, 2), &entry(2, 1)]);
    assert_eq!(changes, [queue_changed("a")]);
    assert_eq!(callers(&state, "a"), ["2", "1"]);
}

#[test]
fn test_what_the_answer_does_not_tell_is_forgotten_after_a_loss() {
    let mut state = asked(&[Part::Queues, Part::Phones]);
    let events = [
        "QueueMemberRinginuse|Queue: a|Interface: PJSIP/1|MemberName: 1|Ringinuse: 1",
        "ContactStatus|EndpointName: 1|URI: sip:1@a|AOR: 1|ContactStatus: Reachable|RoundtripUsec: 9",
    ];
    apply(&mut state, &events);
    let contact = &state.phone("1").unwrap().contacts[0];
    assert!(contact.status.is_some() && contact.round_trip.is_some());
    assert!(state.queue("a").unwrap().members["PJSIP/1"]
        .ring_in_use
        .is_some());

    state.lose(&mut VecDeque::new());
    let contact = &state.phone("1").unwrap().contacts[0];
    assert_eq!((&contact.status, contact.round_trip), (&None, None));
    assert_eq!(
        state.queue("a").unwrap().members["PJSIP/1"].ring_in_use,
        None
    );
}

#[tokio::test]
async fn test_unique_id_can_be_used_again() {
    let mut live = Live::new(Manager::new(), tokio_stream::pending::<Update>()).channels();
    let new = "Newchannel|Channel: PJSIP/1-01|Uniqueid: mine";
    let hangup = "Hangup|Channel: PJSIP/1-01|Uniqueid: mine";
    apply(&mut live.state, &[new, hangup, new]);
    assert!(live.state.channel("mine").is_some());
    // Its event was lost with the connection, so only the answer has it.
    apply(&mut live.state, &[hangup]);
    let reason = "closed".to_string();
    live.read(Update::Disconnected { reason });
    let shown = "CoreShowChannel|Channel: PJSIP/1-02|Uniqueid: mine";
    apply(&mut live.state, &[shown]);
    assert!(live.state.channel("mine").is_some());
}

#[tokio::test(start_paused = true)]
async fn test_failed_refresh_is_asked_again() {
    let mut live = Live::new(Manager::new(), tokio_stream::pending::<Update>()).queues();
    live.state.expect(Part::Queues, "first".to_string());
    live.read(Update::Message(message(
        "Event: QueueStatusComplete|ActionID: first",
    )));
    assert_eq!(live.changes, [Change::Ready]);
    live.changes.clear();
    live.refresh();
    live.ask();
    // Without a connection, it fails.
    let answer = live.answers.join_next().await.unwrap();
    live.read_answer(answer);
    assert!(live.ask_at.is_some() && live.state.is_ready() && live.changes.is_empty());
    live.ask();
    assert_eq!(live.answers.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn test_refresh_during_an_answer_waits_for_its_end() {
    let mut live = Live::new(Manager::new(), tokio_stream::pending::<Update>()).queues();
    live.ask_at = None;
    live.state.expect(Part::Queues, "first".to_string());
    live.refresh();
    live.ask();
    assert!(live.answers.is_empty() && live.state.expects(Part::Queues, "first"));
    let read = |live: &mut Live<_>, text: &str| live.read(Update::Message(message(text)));
    read(&mut live, "Event: QueueParams|ActionID: first|Queue: a");
    read(&mut live, "Event: QueueStatusComplete|ActionID: first");
    // It is known, and is asked once more.
    assert_eq!(live.changes, [queue_changed("a"), Change::Ready]);
    assert!(live.ask_at.unwrap() <= Instant::now());
    live.ask();
    assert_eq!(live.answers.len(), 1);
    // What is left of another answer does not count.
    live.changes.clear();
    read(&mut live, "Event: QueueParams|ActionID: first|Queue: b");
    assert!(live.changes.is_empty() && live.state.queue("b").is_none());
}

#[test]
fn test_each_part_tells_whether_it_is_known() {
    let mut state = asked(&[Part::Queues, Part::Phones]);
    let mut changes = VecDeque::new();
    state.complete(Part::Queues, &mut changes);
    state.refuse(Part::Phones, "Permission denied".to_string(), &mut changes);
    assert!(state.is_known(Part::Queues) && !state.is_known(Part::Phones));
    assert!(!state.is_known(Part::Channels) && !state.is_ready());
}

#[test]
fn test_refresh_does_not_end_while_a_part_failed() {
    let mut state = asked(&[Part::Queues, Part::Phones]);
    let mut changes = VecDeque::new();
    state.complete(Part::Queues, &mut changes);
    state.complete(Part::Phones, &mut changes);
    assert_eq!(changes, [Change::Ready]);
    for part in [Part::Queues, Part::Phones] {
        state.expect(part, "again".to_string());
    }
    state.give_up(Part::Phones);
    state.complete(Part::Queues, &mut changes);
    assert_eq!(changes, [Change::Ready]);
    state.expect(Part::Phones, "last".to_string());
    state.complete(Part::Phones, &mut changes);
    assert_eq!(changes, [Change::Ready, Change::Ready]);
}

#[test]
fn test_answer_shows_a_new_call_with_the_id_of_an_ended_one() {
    let mut state = asked(&[Part::Channels]);
    let hangup = "Hangup|Channel: PJSIP/1-01|Uniqueid: mine";
    let shown = "CoreShowChannel|Channel: PJSIP/1-02|Uniqueid: mine|BridgeId: b";
    // It ended after the question, so the answer is from before it.
    apply(&mut state, &[hangup, shown]);
    assert!(state.channel("mine").is_none());
    // It ended before the question, and the event of the new call was lost.
    state.lose(&mut VecDeque::new());
    state.expect(Part::Channels, "next".to_string());
    apply(&mut state, &[shown]);
    assert!(state.channel("mine").is_some());
    // Ended and used again after the question.
    let new = "Newchannel|Channel: PJSIP/1-02|Uniqueid: mine";
    apply(&mut state, &[hangup, new, shown]);
    let bridge = &state.channel("mine").unwrap().bridge_uniqueid;
    assert_eq!(bridge.as_deref(), Some("b"));
}

#[tokio::test]
async fn test_part_can_be_added_later() {
    let mut live = Live::new(Manager::new(), tokio_stream::pending::<Update>()).queues();
    live.ask_at = None;
    assert!(live.phones().ask_at.is_some());
}

#[tokio::test(start_paused = true)]
async fn test_slow_reader_does_not_lose_the_answer() {
    let mut live = Live::new(Manager::new(), tokio_stream::pending::<Update>()).queues();
    live.ask_at = None;
    live.state.expect(Part::Queues, "id".to_string());
    let late = || {
        let error = SendError::NoResponse(AmiError::Timeout);
        Ok((Part::Queues, "id".to_string(), error))
    };
    // The application took long with each change, and there is more to read.
    let entry = message("Event: QueueParams|ActionID: id|Queue: a");
    live.read(Update::Message(entry));
    live.read_answer(late());
    assert!(live.state.expects(Part::Queues, "id") && live.answers.len() == 1);
    // Nothing else arrived until the next time.
    let answer = live.answers.join_next().await.unwrap();
    live.read_answer(answer);
    assert!(!live.state.expects(Part::Queues, "id") && live.ask_at.is_some());
}

#[test]
fn test_registration_follows_its_events() {
    let mut state = asked(&[Part::Registrations]);
    let detail = |name: &str, user: &str, status: &str| {
        format!(
            "OutboundRegistrationDetail|ObjectName: {name}|ClientUri: sip:{user}@p|ServerUri: sip:p\
             |Endpoint: line|Status: {status}"
        )
    };
    let registry = |user: &str, status: &str| {
        format!("Registry|ChannelType: PJSIP|Username: sip:{user}@p|Domain: sip:p|Status: {status}")
    };
    let changed = |name: &str| {
        let name = name.to_string();
        Change::Registration { name }
    };
    let end = "OutboundRegistrationDetailComplete|ActionID: Registrations";
    let list = [detail("a", "1", "Registered"), detail("b", "2", "Rejected")];
    let changes = apply(&mut state, &[&list[0], &list[1], end]);
    assert_eq!(changes, [changed("a"), changed("b"), Change::Ready]);
    let trunk = state.registration("a").unwrap();
    assert_eq!(trunk.status, RegistrationStatus::Registered);
    assert_eq!(
        (trunk.endpoint.as_deref(), trunk.client_uri.as_deref()),
        (Some("line"), Some("sip:1@p"))
    );

    // It comes with each renewal, and does not have the name.
    let events = [
        registry("1", "Registered"),
        registry("2", "Registered"),
        registry("3", "Rejected"),
    ];
    let events: Vec<&str> = events.iter().map(String::as_str).collect();
    assert_eq!(apply(&mut state, &events), [changed("b")]);
    let statuses = |state: &State| {
        let trunks = state.registrations();
        trunks
            .map(|trunk| (trunk.name.clone(), trunk.status.clone()))
            .collect::<Vec<_>>()
    };
    let registered = |name: &str| (name.to_string(), RegistrationStatus::Registered);
    assert_eq!(statuses(&state), [registered("a"), registered("b")]);
    let lost = RegistrationStatus::Other("New".to_string());
    assert_eq!(apply(&mut state, &[&registry("1", "New")]), [changed("a")]);
    assert_eq!(state.registration("a").unwrap().status, lost);

    // The server forgot it, after every registration was unregistered.
    let mut forgotten = asked(&[Part::Registrations]);
    let without_status = list[0].replace("|Status: Registered", "");
    apply(&mut forgotten, &[&without_status, end]);
    let unregistered = ("a".to_string(), RegistrationStatus::Unregistered);
    assert_eq!(statuses(&forgotten), [unregistered]);

    // With the same addresses, the event does not say which one changed, so it asks.
    let mut both = asked(&[Part::Registrations]);
    let list_of_both = [detail("a", "1", "Registered"), detail("b", "1", "Rejected")];
    apply(&mut both, &[&list_of_both[0], &list_of_both[1], end]);
    assert_eq!(both.to_ask(), []);
    let event = format!("Event: {}", registry("1", "Rejected"));
    let mut changes = VecDeque::new();
    assert!(both.apply(&message(&event), &mut changes));
    assert_eq!(
        (changes.len(), both.to_ask()),
        (0, vec![Part::Registrations])
    );
    assert_eq!(statuses(&both)[0], registered("a"));

    // The same user in another provider.
    let other = registry("1", "Rejected").replace("Domain: sip:p", "Domain: sip:q");
    assert_eq!(apply(&mut state, &[&other]), []);

    // It is not in the configuration anymore.
    state.expect(Part::Registrations, "Registrations".to_string());
    assert_eq!(
        apply(&mut state, &[&list[1], end]),
        [changed("b"), changed("a"), Change::Ready]
    );
    assert_eq!(statuses(&state).len(), 1);

    let mut state = asked(&[Part::Registrations]);
    state.restrict_to(Tenant::new("b"));
    apply(&mut state, &[&detail("b-1", "1", "Registered"), &list[0]]);
    assert_eq!(statuses(&state), [registered("b-1")]);
    // Another customer may have one with the same addresses, which is not here.
    apply(&mut state, &[end]);
    let event = format!("Event: {}", registry("1", "Rejected"));
    let mut changes = VecDeque::new();
    assert!(state.apply(&message(&event), &mut changes));
    assert_eq!(
        (changes.len(), state.to_ask()),
        (0, vec![Part::Registrations])
    );
    assert_eq!(statuses(&state), [registered("b-1")]);
}
