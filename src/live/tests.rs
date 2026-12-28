use super::*;
use crate::tests::{answer_actions, fake_server, serve_actions};
use crate::AmiMessage;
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
    assert_eq!(changes, vec![Change::Queue("a".to_string()); 3]);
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
    let expected = [
        Change::Channel("1.1".to_string()),
        Change::Phone("1".to_string()),
        Change::Ready,
    ];
    assert_eq!(changes, expected);
    assert!(state.is_ready());
    let bridge: Vec<_> = state.bridge("b").map(|live| &live.channel.name).collect();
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
    for part in state.parts() {
        state.expect(part, format!("{part:?}"));
    }
    let events = [
        "QueueParams|Queue: a",
        END,
        "CoreShowChannelsComplete|ActionID: Channels",
        "EndpointListComplete|ActionID: Phones",
    ];
    let expected = [
        Change::Queue("a".to_string()),
        Change::Queue("b".to_string()),
        Change::Channel("1.1".to_string()),
        Change::Phone("1".to_string()),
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
    assert_eq!(live.bridge.as_deref(), Some("b"));

    let late = event("Newstate", "");
    let changes = apply(&mut state, &[&event("Hangup", "Cause: 16"), &late]);
    assert_eq!(changes, [Change::Channel("1.1".to_string())]);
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
    assert_eq!(changes, vec![Change::Phone("1".to_string()); 2]);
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
    assert_eq!(changes, [Change::NotReady]);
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
    use tokio::io::AsyncBufReadExt;
    let mut action = String::new();
    while !action.ends_with("\r\n\r\n") {
        assert!(server.read_line(&mut action).await.unwrap() > 0);
    }
    let id = action.split_once("ActionID: ").unwrap().1;
    let id = id.split_once("\r\n").unwrap().0;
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
    let refused = |message: &str| {
        let mut response = serde_json::json!({"Response": "Error"});
        response["Message"] = message.into();
        Err(SendError::Refused(
            serde_json::from_value(response).unwrap(),
        ))
    };
    live.read_answer(Part::Phones, "old", refused("No endpoints found"));
    assert!(live.changes.is_empty() && !live.state.is_ready());
    // The phone is only in the old answer.
    live.read_answer(Part::Phones, "new", refused("No endpoints found"));
    assert_eq!(
        live.changes,
        [Change::Phone("1".to_string()), Change::Ready]
    );

    live.changes.clear();
    live.state.expect(Part::Phones, "last".to_string());
    live.read_answer(Part::Phones, "last", refused("Permission denied"));
    let message = "Permission denied".to_string();
    let part = Part::Phones;
    assert_eq!(live.changes, [Change::Refused { part, message }]);
    assert!(!live.state.is_ready());
}
