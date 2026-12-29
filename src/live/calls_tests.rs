use super::calls::Tracer;
use super::*;
use crate::events::Event;
use crate::AmiMessage;
use std::time::SystemTime;

/// The events of a test. `C 1.1` is a channel with this ID, in the call `1.1` unless it says
/// `C 1.2<1.1`, and `D` is the same for the one that is called.
struct Calls {
    tracer: Tracer,
    changes: VecDeque<Change>,
    now: u64,
}

fn channel_headers(prefix: &str, id: &str) -> String {
    let (uniqueid, linkedid) = id.split_once('<').unwrap_or((id, "1.1"));
    let linkedid = if id.contains('<') || !uniqueid.starts_with("9.") {
        linkedid
    } else {
        uniqueid
    };
    let name = match uniqueid {
        "1.8" => "PJSIP/trunk-a-01".to_string(),
        "1.9" | "9.9" => "PJSIP/trunk-b-01".to_string(),
        "1.6" => "Local/1@a-01;1".to_string(),
        other => format!("PJSIP/{other}-01"),
    };
    let uniqueid = format!("{prefix}Uniqueid: {uniqueid}\r\n{prefix}Linkedid: {linkedid}");
    format!("{prefix}Channel: {name}\r\n{uniqueid}\r\n")
}

impl Calls {
    fn new() -> Self {
        let trunks = ["PJSIP/trunk-a", "PJSIP/trunk-b"];
        let tracer = Tracer::new(trunks.map(str::to_string).to_vec());
        Self {
            tracer,
            changes: VecDeque::new(),
            now: 100,
        }
    }

    /// Each event comes one second after the previous one.
    fn read(&mut self, events: &[&str]) -> &mut Self {
        for text in events {
            let mut parts = text.split('|');
            let mut message = format!("Event: {}\r\n", parts.next().unwrap());
            for part in parts {
                let text = match part.split_once(' ') {
                    Some(("C", id)) => channel_headers("", id),
                    Some(("D", id)) => channel_headers("Dest", id),
                    Some(("T", id)) => channel_headers("Target", id),
                    Some(("S", id)) => channel_headers("Spyer", id),
                    Some(("E", id)) => channel_headers("Spyee", id),
                    Some(("X", id)) => channel_headers("Transferer", id),
                    Some(("Y", id)) => channel_headers("Transferee", id),
                    Some(("O", id)) => channel_headers("OrigTransferer", id),
                    Some(("N", id)) => channel_headers("SecondTransferer", id),
                    _ => format!("{part}\r\n"),
                };
                message.push_str(&text);
            }
            let event = Event::from(&AmiMessage::parse(&format!("{message}\r\n")));
            assert_ne!(event, Event::Other, "{text}");
            self.now += 1;
            let at = SystemTime::UNIX_EPOCH + Duration::from_secs(self.now);
            self.tracer.apply(&event, at, &mut self.changes);
        }
        self
    }

    /// The only call, after its last events.
    async fn end(&mut self) -> Call {
        let at = self.tracer.finish_at().expect("it goes on");
        tokio::time::sleep_until(at).await;
        let mut calls = self.tracer.finish();
        assert_eq!(calls.len(), 1, "{calls:?}");
        if self.tracer.calls().count() == 0 {
            assert_eq!(self.tracer.size(), 0, "{:?}", self.tracer);
        }
        calls.remove(0)
    }
}

/// Each step in a line, with the seconds that it took.
fn steps(call: &Call) -> Vec<String> {
    let step = |step: &Step| {
        let took = step.ended.map(|ended| ended.duration_since(step.started));
        let took = took.map_or("?".to_string(), |took| took.unwrap().as_secs().to_string());
        let text = |text: &Option<String>| text.clone().unwrap_or("-".to_string());
        let activity = match &step.activity {
            Activity::Menu {
                context,
                extension,
                digits,
                choice,
                ..
            } => {
                format!("menu {extension}@{context} [{digits}] {}", text(choice))
            }
            Activity::Queue { queue, outcome, .. } => format!("queue {queue} {outcome:?}"),
            Activity::Ring {
                to,
                queue,
                member_name,
                status,
                ..
            } => {
                let status = status.as_ref().map(|status| format!("{status:?}"));
                format!(
                    "ring {to} {} {} {}",
                    text(queue),
                    text(member_name),
                    text(&status)
                )
            }
            Activity::Talk { participants, .. } => {
                let ids: Vec<_> = participants
                    .iter()
                    .map(|who| who.uniqueid.as_str())
                    .collect();
                format!("talk {}", ids.join("+"))
            }
            Activity::Transfer {
                is_attended,
                extension,
                transferee,
                result,
                ..
            } => {
                let how = if *is_attended { "attended" } else { "blind" };
                let who = text(transferee);
                format!("{how} {who} to {} {}", text(extension), text(result))
            }
            Activity::UserEvent { name, fields, .. } => {
                let fields = fields.iter().map(|(name, value)| format!("{name}={value}"));
                format!("event {name} [{}]", fields.collect::<Vec<_>>().join(","))
            }
            Activity::Pickup { target, .. } => format!("pickup {}", text(target)),
            Activity::Spied { by, .. } => format!("spied {by}"),
            Activity::Hold { .. } => "hold".to_string(),
            Activity::Recording { .. } => "recording".to_string(),
        };
        format!("{} {activity} {took}", step.uniqueid)
    };
    call.steps.iter().map(step).collect()
}

const DIAL: [&str; 5] = [
    "Newchannel|C 1.1|Exten: 200|CallerIDNum: 100",
    "Newchannel|C 1.2",
    "DialBegin|C 1.1|D 1.2",
    "DialState|C 1.1|D 1.2|DialStatus: RINGING",
    "DialEnd|C 1.1|D 1.2|DialStatus: ANSWER",
];

const TALK: [&str; 3] = [
    "Newstate|C 1.1|ChannelState: 6",
    "BridgeEnter|C 1.2|BridgeUniqueid: b",
    "BridgeEnter|C 1.1|BridgeUniqueid: b",
];

const END: [&str; 4] = [
    "BridgeLeave|C 1.2|BridgeUniqueid: b",
    "BridgeLeave|C 1.1|BridgeUniqueid: b",
    "Hangup|C 1.2|Cause: 16",
    "Hangup|C 1.1|Cause: 16",
];

#[tokio::test(start_paused = true)]
async fn test_answered_call_has_its_steps_and_its_times() {
    let mut calls = Calls::new();
    calls.read(&DIAL).read(&TALK);
    let call = calls.tracer.call("1.1").unwrap();
    assert_eq!(
        steps(call),
        ["1.1 ring 1.2 - - Answered 2", "1.2 talk 1.2+1.1 ?"]
    );
    assert!(call.ended.is_none() && calls.tracer.finish_at().is_none());
    assert_eq!(
        calls.changes.back(),
        Some(&Change::Call {
            id: "1.1".to_string()
        })
    );

    let call = calls.read(&END).end().await;
    assert_eq!(
        steps(&call),
        ["1.1 ring 1.2 - - Answered 2", "1.2 talk 1.2+1.1 1"]
    );
    let seconds = |time: SystemTime| {
        time.duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs()
    };
    assert_eq!(
        (seconds(call.started), seconds(call.ended.unwrap())),
        (101, 112)
    );
    let caller = call.caller().unwrap();
    assert_eq!(caller.uniqueid, "1.1");
    assert_eq!(seconds(caller.answered.unwrap()), 106);
    assert_eq!(caller.caller_id_number.as_deref(), Some("100"));
    assert_eq!(caller.extension.as_deref(), Some("200"));
    assert_eq!((caller.cause, caller.kind), (Some(16), ChannelKind::Device));
    assert_eq!(call.talked(), Duration::from_secs(1));
    assert!(call.is_complete && call.waited().is_zero());
    assert_eq!(calls.tracer.calls().count(), 0);
}

#[tokio::test(start_paused = true)]
async fn test_late_events_do_not_change_the_trace() {
    let mut calls = Calls::new();
    calls.read(&DIAL).read(&TALK);
    // The bridge and the queue can tell the end after the channel.
    calls.read(&[END[2], END[3], END[0], END[1]]);
    let call = calls.end().await;
    assert_eq!(
        steps(&call),
        ["1.1 ring 1.2 - - Answered 2", "1.2 talk 1.2+1.1 1"]
    );
    // After it ended, they do not start another one.
    calls.read(&[END[0], TALK[0]]);
    assert_eq!(calls.tracer.calls().count(), 0);
}

#[tokio::test(start_paused = true)]
async fn test_first_trunk_fails_and_another_one_is_used() {
    let mut calls = Calls::new();
    let call = calls
        .read(&[
            DIAL[0],
            "Newchannel|C 1.8",
            "DialBegin|C 1.1|D 1.8",
            "DialEnd|C 1.1|D 1.8|DialStatus: BUSY",
            "Hangup|C 1.8|Cause: 17",
            "Newchannel|C 1.9",
            "DialBegin|C 1.1|D 1.9",
            "DialEnd|C 1.1|D 1.9|DialStatus: ANSWER",
            "Hangup|C 1.9|Cause: 16",
            "Hangup|C 1.1|Cause: 16",
        ])
        .end()
        .await;
    let expected = ["1.1 ring 1.8 - - Busy 1", "1.1 ring 1.9 - - Answered 1"];
    assert_eq!(steps(&call), expected);
    assert_eq!(call.direction(), Some(Direction::Outbound));
    let kinds: Vec<_> = call.channels.iter().map(|channel| channel.kind).collect();
    assert_eq!(
        kinds,
        [ChannelKind::Device, ChannelKind::Trunk, ChannelKind::Trunk]
    );
}

#[tokio::test(start_paused = true)]
async fn test_menus_have_the_digits_and_the_choice() {
    let at = |place: &str, application: &str| {
        let (extension, context) = place.split_once('@').unwrap();
        format!("Newexten|C 9.9|Context: {context}|Exten: {extension}|Application: {application}")
    };
    let digit = |digit: &str, how: &str| format!("DTMFEnd|C 9.9|Digit: {digit}|Direction: {how}");
    let events = [
        "Newchannel|C 9.9".to_string(),
        at("s@main", "Answer"),
        at("s@main", "BackGround"),
        at("s@main", "WaitExten"),
        digit("5", "Sent"),
        digit("9", "Received"),
        at("i@main", "Goto"),
        at("s@main", "BackGround"),
        digit("2", "Received"),
        at("2@main", "Goto"),
        at("s@sub", "Read"),
        digit("3", "Received"),
        digit("4", "Received"),
        at("s@sub", "GotoIf"),
        at("s@last", "Read"),
        at("h@last", "NoOp"),
        "Hangup|C 9.9|Cause: 16".to_string(),
    ];
    let events: Vec<&str> = events.iter().map(String::as_str).collect();
    let call = Calls::new().read(&events).end().await;
    let expected = [
        "9.9 menu s@main [9] i 4",
        "9.9 menu s@main [2] 2 2",
        "9.9 menu s@sub [34] - 3",
        "9.9 menu s@last [] - 1",
    ];
    assert_eq!(steps(&call), expected);
    assert_eq!(call.direction(), Some(Direction::Inbound));
}

const QUEUE: [&str; 3] = [
    "Newchannel|C 1.1",
    "Newexten|C 1.1|Context: a|Exten: q|Priority: 1|Application: Queue",
    "QueueCallerJoin|C 1.1|Context: a|Exten: q|Priority: 1|Queue: a",
];

#[tokio::test(start_paused = true)]
async fn test_queue_has_each_agent_and_the_one_that_answered() {
    let mut calls = Calls::new();
    calls.read(&QUEUE).read(&[
        "Newchannel|C 1.2",
        "AgentCalled|C 1.1|D 1.2|Queue: a|Interface: PJSIP/2|MemberName: Ana",
        "DialBegin|C 1.1|D 1.2",
        "Newchannel|C 1.3",
        // The other order.
        "DialBegin|C 1.1|D 1.3",
        "AgentCalled|C 1.1|D 1.3|Queue: a|Interface: PJSIP/3|MemberName: Bia",
        // Each agent that does not answer has two ends.
        "AgentRingNoAnswer|C 1.1|D 1.2|Queue: a|Interface: PJSIP/2|MemberName: Ana",
        "DialEnd|C 1.1|D 1.2|DialStatus: NOANSWER",
        "DialEnd|C 1.1|D 1.2|DialStatus: CANCEL",
        "Hangup|C 1.2|Cause: 0",
        "DialEnd|C 1.1|D 1.3|DialStatus: ANSWER",
        "QueueCallerLeave|C 1.1|Queue: a",
        "AgentConnect|C 1.1|D 1.3|Queue: a|Interface: PJSIP/3|MemberName: Bia",
        "Hangup|C 1.3|Cause: 16",
        "Hangup|C 1.1|Cause: 16",
    ]);
    let call = calls.end().await;
    let expected = [
        "1.1 queue a Some(Answered) 12",
        "1.1 ring 1.2 a Ana NoAnswer 5",
        "1.1 ring 1.3 a Bia Answered 6",
    ];
    assert_eq!(steps(&call), expected);
    assert_eq!(call.waited(), Duration::from_secs(12));
}

#[tokio::test(start_paused = true)]
async fn test_queue_tells_who_gave_up_from_who_waited_too_long() {
    let abandon = "QueueCallerAbandon|C 1.1|Queue: a";
    let leave = "QueueCallerLeave|C 1.1|Queue: a";
    let hangup = "Hangup|C 1.1|Cause: 16";
    let (request, soft) = ("HangupRequest|C 1.1", "SoftHangupRequest|C 1.1");
    for (events, outcome) in [
        // The server says that both gave up.
        (vec![request, abandon, leave, soft, hangup], "Abandoned"),
        (vec![soft, abandon, leave, hangup], "Abandoned"),
        (vec![hangup, abandon, leave], "Abandoned"),
        (vec![abandon, leave, soft, hangup], "Left"),
        // By a key.
        (vec![leave, hangup], "Left"),
    ] {
        let mut calls = Calls::new();
        let call = calls.read(&QUEUE).read(&events).end().await;
        let step = &steps(&call)[0];
        assert!(
            step.contains(&format!("queue a Some({outcome})")),
            "{events:?}: {step}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn test_transfer_goes_on_without_the_one_who_transferred() {
    let mut calls = Calls::new();
    let call = calls
        .read(&DIAL)
        .read(&TALK)
        .read(&[
            "Hold|C 1.2",
            "Unhold|C 1.2",
            "BlindTransfer|Result: Success|X 1.2|Y 1.1|Context: a|Extension: 300",
            "BridgeLeave|C 1.2|BridgeUniqueid: b",
            "Hangup|C 1.2|Cause: 16",
            "BridgeLeave|C 1.1|BridgeUniqueid: b",
            "Newchannel|C 1.3",
            "DialBegin|C 1.1|D 1.3",
            "DialEnd|C 1.1|D 1.3|DialStatus: BUSY",
            "Hangup|C 1.3|Cause: 17",
            "Hangup|C 1.1|Cause: 17",
        ])
        .end()
        .await;
    let expected = [
        "1.1 ring 1.2 - - Answered 2",
        "1.2 talk 1.2+1.1 4",
        "1.2 hold 1",
        "1.2 blind 1.1 to 300 Success 0",
        "1.1 ring 1.3 - - Busy 1",
    ];
    assert_eq!(steps(&call), expected);
}

#[tokio::test(start_paused = true)]
async fn test_joined_calls_become_one() {
    let mut calls = Calls::new();
    calls.read(&DIAL[..3]).read(&["Newchannel|C 9.1"]);
    assert_eq!(calls.tracer.calls().count(), 2);
    calls.changes.clear();
    calls.read(&[
        // Another phone answers the call.
        "Pickup|C 9.1|T 1.2",
        "DialEnd|C 1.1|D 9.1|DialStatus: ANSWER",
        "BridgeEnter|C 9.1|BridgeUniqueid: b",
        "BridgeEnter|C 1.1|BridgeUniqueid: b",
        "Hangup|C 1.2|Cause: 26",
        "BridgeLeave|C 9.1<1.1|BridgeUniqueid: b",
        "Hangup|C 9.1<1.1|Cause: 16",
        "Hangup|C 1.1|Cause: 16",
    ]);
    let gone = Change::Call {
        id: "9.1".to_string(),
    };
    assert!(calls.changes.contains(&gone));
    let call = calls.end().await;
    assert_eq!(
        (call.id.as_str(), call.joined.as_slice()),
        ("1.1", &["9.1".to_string()][..])
    );
    assert_eq!(call.channels.len(), 3);
    let steps = steps(&call);
    assert!(steps.contains(&"9.1 pickup 1.2 0".to_string()), "{steps:?}");
    assert!(
        steps.contains(&"1.1 talk 1.1+9.1 2".to_string()),
        "{steps:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn test_recording_and_supervisor_are_steps() {
    let mut calls = Calls::new();
    calls.read(&DIAL).read(&[
        "MixMonitorStart|C 1.1",
        "Newchannel|C 9.1",
        "ChanSpyStart|S 9.1|E 1.1",
        "ChanSpyStop|S 9.1|E 1.1",
        "MixMonitorStop|C 1.1",
    ]);
    let call = calls.tracer.call("1.1").unwrap();
    assert_eq!(steps(call)[1..], ["1.1 recording 4", "1.1 spied 9.1 1"]);
    // The supervisor is not in the call.
    assert_eq!((call.channels.len(), calls.tracer.calls().count()), (2, 2));
}

#[tokio::test(start_paused = true)]
async fn test_call_without_all_of_its_events_says_it() {
    // It started before the connection.
    let mut calls = Calls::new();
    calls.read(&["CoreShowChannel|C 1.1|Duration: 00:00:30"]);
    let call = calls.tracer.call("1.1").unwrap();
    let started = call.started.duration_since(SystemTime::UNIX_EPOCH);
    assert!(!call.is_complete && started.unwrap().as_secs() == 71);

    // Events are lost, and its end too.
    let mut calls = Calls::new();
    calls.read(&DIAL).read(&["Newchannel|C 9.1"]);
    assert!(calls.tracer.call("1.1").unwrap().is_complete);
    calls.tracer.lose();
    assert!(!calls.tracer.call("1.1").unwrap().is_complete);
    calls.tracer.retain(|uniqueid| uniqueid == "9.1");
    let call = calls.end().await;
    assert_eq!(
        (call.id.as_str(), call.ended, call.is_complete),
        ("1.1", None, false)
    );
    // A step has no end if it is not known.
    assert_eq!(calls.tracer.calls().count(), 1);
}

#[tokio::test(start_paused = true)]
async fn test_call_does_not_grow_without_limit() {
    let mut calls = Calls::new();
    calls.read(&QUEUE);
    for agent in 0..3_000 {
        let agent = format!("5.{agent}<1.1");
        let ring = [
            format!("Newchannel|C {agent}"),
            format!("AgentCalled|C 1.1|D {agent}|Queue: a|Interface: x|MemberName: x"),
            format!("DialBegin|C 1.1|D {agent}"),
            format!("DialEnd|C 1.1|D {agent}|DialStatus: NOANSWER"),
            format!("Hangup|C {agent}|Cause: 0"),
        ];
        calls.read(&ring.iter().map(String::as_str).collect::<Vec<_>>());
    }
    let call = calls.tracer.call("1.1").unwrap();
    assert!(call.steps.len() <= 1_000 && call.channels.len() <= 1_001);
    assert_eq!(call.steps.len() + call.omitted_steps, 3_001);
    // What matters is still there.
    assert_eq!(call.caller().unwrap().uniqueid, "1.1");
    assert!(steps(call)[0].starts_with("1.1 queue a"));
    assert!(call.is_complete);
}

#[tokio::test(start_paused = true)]
async fn test_time_that_overlaps_counts_once() {
    let mut calls = Calls::new();
    let call = calls
        .read(&[
            "Newchannel|C 1.1",
            "Newchannel|C 1.6",
            "Newchannel|C 1.7",
            "BridgeEnter|C 1.1|BridgeUniqueid: b",
            "BridgeEnter|C 1.6|BridgeUniqueid: b",
            "BridgeEnter|C 1.7|BridgeUniqueid: c",
            "BridgeEnter|C 1.6|BridgeUniqueid: c",
            "BridgeLeave|C 1.6|BridgeUniqueid: c",
            "BridgeLeave|C 1.6|BridgeUniqueid: b",
            "Hangup|C 1.1|Cause: 16",
            "Hangup|C 1.6|Cause: 16",
            "Hangup|C 1.7|Cause: 16",
        ])
        .end()
        .await;
    assert_eq!(call.talked(), Duration::from_secs(4));
    assert_eq!(call.channel("1.6").unwrap().kind, ChannelKind::Local);
}

#[tokio::test(start_paused = true)]
async fn test_direction_is_the_one_of_the_trunk() {
    let end = "Hangup|C 1.8|Cause: 16";
    for (events, expected) in [
        (vec!["Newchannel|C 1.8", end], Direction::Inbound),
        // The server calls the trunk first, also after a `Local`.
        (
            vec!["Newchannel|C 1.8", "DialBegin|D 1.8", end],
            Direction::Outbound,
        ),
        (
            vec![
                "Newchannel|C 1.6",
                "Newchannel|C 1.8",
                "DialBegin|C 1.6|D 1.8",
                end,
            ],
            Direction::Outbound,
        ),
        (vec!["Newchannel|C 1.2"], Direction::Internal),
    ] {
        let mut calls = Calls::new();
        calls.read(&events);
        let call = calls.tracer.calls().next().unwrap();
        assert_eq!(call.direction(), Some(expected), "{events:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn test_call_that_was_over_goes_on_with_another_channel() {
    let mut calls = Calls::new();
    calls.read(&[
        "Newchannel|C 1.1",
        "Hangup|C 1.1|Cause: 16",
        "Newchannel|C 1.2",
    ]);
    let at = calls.tracer.finish_at().unwrap();
    tokio::time::sleep_until(at).await;
    assert_eq!(calls.tracer.finish(), []);
    let call = calls.read(&["Hangup|C 1.2|Cause: 16"]).end().await;
    assert_eq!(call.channels.len(), 2);

    // Two calls that were over are joined by a late event.
    let mut calls = Calls::new();
    calls.read(&[
        "Newchannel|C 1.1",
        "Newchannel|C 9.1",
        "Hangup|C 1.1|Cause: 16",
        "Hangup|C 9.1|Cause: 16",
        "BridgeLeave|C 9.1<1.1|BridgeUniqueid: b",
    ]);
    assert_eq!(calls.end().await.channels.len(), 2);
}

#[tokio::test(start_paused = true)]
async fn test_unique_id_of_a_call_can_be_used_again() {
    let mut calls = Calls::new();
    let events = ["Newchannel|C 1.1", "Hangup|C 1.1|Cause: 16"];
    for _ in 0..2 {
        assert!(calls.read(&events).end().await.is_complete);
    }
}

#[tokio::test(start_paused = true)]
async fn test_what_is_known_after_a_loss() {
    let mut calls = Calls::new();
    calls.read(&DIAL).read(&TALK).read(&["Newchannel|C 1.3"]);
    calls.read(&[
        "QueueCallerJoin|C 1.3|Queue: a",
        "QueueCallerLeave|C 1.3|Queue: a",
    ]);
    calls.tracer.lose();
    // The answer of the server: 1.1 is in another bridge, and 1.2 does not exist.
    calls.read(&[
        "CoreShowChannel|C 1.1|Duration: 00:00:30|BridgeId: c",
        "CoreShowChannel|C 1.3|BridgeId: c",
    ]);
    calls.tracer.retain(|uniqueid| uniqueid != "1.2");
    let call = calls.tracer.call("1.1").unwrap();
    // The creation of this one was seen, so its time does not change.
    let started = call.started.duration_since(SystemTime::UNIX_EPOCH);
    assert_eq!(started.unwrap().as_secs(), 101);
    let talks = |step: &&Step| matches!(step.activity, Activity::Talk { .. });
    let talks: Vec<_> = call.steps.iter().filter(talks).collect();
    assert_eq!(talks.len(), 2);
    assert!(talks[0].ended.is_some() && talks[1].ended.is_none());

    // The end of 1.2 arrives after all.
    let ends = [
        "Hangup|C 1.2|Cause: 16",
        "Hangup|C 1.1|Cause: 16",
        "Hangup|C 1.3|Cause: 16",
    ];
    let call = calls.read(&ends).end().await;
    assert!(call.ended.is_some() && !call.is_complete);
    // It is not known whether the caller gave up.
    assert!(steps(&call)
        .iter()
        .any(|step| step.starts_with("1.3 queue a None")));
}

#[tokio::test(start_paused = true)]
async fn test_channel_that_was_there_has_its_time_and_its_name() {
    let mut calls = Calls::new();
    calls.read(&["CoreShowChannel|C 1.1|Duration: 00:00:30"]);
    let call = calls.tracer.call("1.1").unwrap();
    assert_eq!(call.caller().unwrap().started, call.started);
    // Such as in some transfers.
    calls.read(&["Rename|C 1.1|Newname: PJSIP/trunk-a-00000009"]);
    let caller = calls.tracer.call("1.1").unwrap().caller().unwrap();
    assert_eq!(
        (caller.name.as_str(), caller.kind),
        ("PJSIP/trunk-a-00000009", ChannelKind::Trunk)
    );
}

#[tokio::test(start_paused = true)]
async fn test_who_only_waits_in_a_bridge_does_not_talk() {
    let mut calls = Calls::new();
    calls.read(&["Newchannel|C 1.1", "Newchannel|C 9.1"]);
    calls.read(&[
        "BridgeEnter|C 1.1|BridgeUniqueid: b|BridgeType: holding",
        "BridgeEnter|C 9.1|BridgeUniqueid: b|BridgeType: holding",
    ]);
    assert_eq!(calls.tracer.calls().count(), 2);
    assert!(calls.tracer.calls().all(|call| call.steps.is_empty()));
}

#[tokio::test(start_paused = true)]
async fn test_menu_ends_when_the_call_goes_on_in_its_extension() {
    let menu = "Newexten|C 1.1|Context: a|Exten: s|Priority: 2|Application: Read";
    let join = "QueueCallerJoin|C 1.1|Context: a|Exten: s|Priority: 3|Queue: a";
    let mut calls = Calls::new();
    calls.read(&["Newchannel|C 1.1", menu, join]);
    let call = calls.tracer.call("1.1").unwrap();
    assert_eq!(steps(call), ["1.1 menu s@a [] - 1", "1.1 queue a None ?"]);
    let mut calls = Calls::new();
    calls.read(&["Newchannel|C 1.1", menu, "DialBegin|C 1.1|D 1.2"]);
    let call = calls.tracer.call("1.1").unwrap();
    assert_eq!(steps(call)[0], "1.1 menu s@a [] - 1");
}

fn update(headers: &str) -> Update {
    let text = format!("{}\r\n\r\n", headers.replace('|', "\r\n"));
    Update::Message(AmiMessage::parse(&text))
}

#[tokio::test(start_paused = true)]
async fn test_live_tells_each_call_and_its_end() {
    let channel = |id: &str, name: &str| format!("|Channel: {name}|Uniqueid: {id}|Linkedid: {id}");
    let (ours, other) = (
        channel("1", "PJSIP/acme-1-01"),
        channel("2", "PJSIP/beta-1-01"),
    );
    let mut updates = Vec::new();
    for (time, channel) in [("100.5", &ours), ("101", &other)] {
        updates.push(update(&format!(
            "Event: Newchannel|Timestamp: {time}{channel}"
        )));
        updates.push(update(&format!("Event: Hangup|Timestamp: 102{channel}")));
    }
    let updates = tokio_stream::iter(updates).chain(tokio_stream::pending());
    let mut live = Live::new(Manager::new(), Box::pin(updates)).calls();
    live = live.tenant(crate::Tenant::new("acme"));
    let mut changes = Vec::new();
    while changes
        .last()
        .map_or(true, |change| !matches!(change, Change::CallEnded { .. }))
    {
        changes.push(live.next().await.unwrap());
    }
    let Some(Change::CallEnded { call }) = changes.pop() else {
        panic!("no call");
    };
    // The times are the ones of the server.
    let took = call.ended.unwrap().duration_since(call.started).unwrap();
    assert_eq!(took, Duration::from_millis(1500));
    let id = "1".to_string();
    assert!(changes.contains(&Change::Call { id }));
    let id = "2".to_string();
    assert!(!changes.contains(&Change::Call { id }), "{changes:?}");
    assert_eq!(live.state().calls().count(), 0);
}

#[tokio::test(start_paused = true)]
async fn test_live_ends_the_calls_whose_end_was_lost() {
    let mut live = Live::new(Manager::new(), tokio_stream::pending::<Update>()).calls();
    let channel = |id: u32| format!("|Channel: PJSIP/{id}-01|Uniqueid: {id}|Linkedid: {id}");
    for id in [1, 2] {
        live.read(update(&format!("Event: Newchannel{}", channel(id))));
    }
    assert!(live.state().calls().all(|call| call.is_complete));
    live.read(Update::Missed(1));
    assert!(live.state().calls().all(|call| !call.is_complete));
    live.state.expect(Part::Channels, "q".to_string());
    live.read(update(&format!(
        "Event: CoreShowChannel|ActionID: q{}",
        channel(2)
    )));
    live.read(update("Event: CoreShowChannelsComplete|ActionID: q"));
    live.changes.clear();
    live.ask_at = None;
    let Some(Change::CallEnded { call }) = live.next().await else {
        panic!("no call");
    };
    assert_eq!((call.id.as_str(), call.ended), ("1", None));
    assert!(live.state().call("2").is_some());
}

#[tokio::test(start_paused = true)]
async fn test_transfer_comes_before_what_it_causes() {
    let blind = "BlindTransfer|Result: Success|X 1.2|Y 1.1|Context: a|Extension: q";
    let attended = "AttendedTransfer|Result: Success|O 1.2|N 1.2|Y 1.1";
    let causes = [
        "BridgeLeave|C 1.2|BridgeUniqueid: b",
        "QueueCallerJoin|C 1.1|Queue: a",
    ];
    for (transfer, line) in [
        (blind, "1.2 blind 1.1 to q Success 0"),
        (attended, "1.2 attended 1.1 to - Success 0"),
    ] {
        // The server has no order between them.
        for events in [
            [transfer, causes[0], causes[1]],
            [causes[0], transfer, causes[1]],
            [causes[0], causes[1], transfer],
        ] {
            let mut calls = Calls::new();
            calls.read(&DIAL).read(&TALK).read(&events);
            let steps = steps(calls.tracer.call("1.1").unwrap());
            assert_eq!(steps[2..], [line, "1.1 queue a None ?"], "{events:?}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn test_caller_that_went_on_can_wait_in_another_queue() {
    let abandon = "QueueCallerAbandon|C 1.1|Queue: a";
    let mut calls = Calls::new();
    calls
        .read(&QUEUE)
        .read(&["SoftHangupRequest|C 1.1", QUEUE[2], abandon]);
    let steps = steps(calls.tracer.call("1.1").unwrap());
    assert!(steps[1].starts_with("1.1 queue a Some(Left)"), "{steps:?}");
}

#[tokio::test(start_paused = true)]
async fn test_calls_in_a_conference_are_not_joined() {
    let mut calls = Calls::new();
    calls.read(&["Newchannel|C 9.1", "Newchannel|C 9.2", "Newchannel|C 9.3"]);
    let enter = |id: u32| format!("BridgeEnter|C 9.{id}|BridgeUniqueid: b|BridgeType: base");
    let leave = |id: u32| format!("BridgeLeave|C 9.{id}|BridgeUniqueid: b|BridgeType: base");
    calls.read(&[&enter(1)]);
    calls.changes.clear();
    let changed = |calls: &mut Calls| {
        let mut ids: Vec<_> = calls.changes.drain(..).collect();
        ids.sort_by_key(|change| format!("{change:?}"));
        let id = |change| match change {
            Change::Call { id } => id,
            other => panic!("{other:?}"),
        };
        ids.into_iter().map(id).collect::<Vec<_>>()
    };
    calls.read(&[&enter(2)]);
    // The one that was alone talks too.
    assert_eq!(changed(&mut calls), ["9.1", "9.2"]);
    calls.read(&[&enter(3), &leave(1)]);
    assert_eq!(changed(&mut calls), ["9.1", "9.3"]);
    calls.read(&[&leave(2)]);
    assert_eq!(changed(&mut calls), ["9.2", "9.3"]);
    for (id, took) in [("9.1", 2), ("9.2", 3), ("9.3", 2)] {
        let call = calls.tracer.call(id).unwrap();
        assert_eq!(steps(call), [format!("{id} talk {id} {took}")]);
    }
}

#[tokio::test(start_paused = true)]
async fn test_calls_that_are_parked_in_the_same_place_do_not_talk() {
    let mut calls = Calls::new();
    calls.read(&[
        "CoreShowChannel|C 9.1|BridgeId: b",
        "CoreShowChannel|C 9.2|BridgeId: b",
    ]);
    assert_eq!(calls.tracer.calls().count(), 2);
    assert!(calls.tracer.calls().all(|call| call.steps.is_empty()));
}

#[tokio::test(start_paused = true)]
async fn test_menu_does_not_have_the_digits_of_another_application() {
    let run = |application: &str| {
        format!("Newexten|C 1.1|Context: a|Exten: 8|Priority: 1|Application: {application}")
    };
    let digit = |digit: u32| format!("DTMFEnd|C 1.1|Digit: {digit}|Direction: Received");
    let next = "Newexten|C 1.1|Context: a|Exten: 9|Priority: 1|Application: NoOp";
    for (application, choice) in [("VoiceMailMain", "-"), ("Playback", "9")] {
        let mut calls = Calls::new();
        calls.read(&[
            "Newchannel|C 1.1",
            &run("Read"),
            &digit(2),
            &run(application),
        ]);
        calls.read(&[&digit(7), &digit(7), next]);
        let steps = steps(calls.tracer.call("1.1").unwrap());
        assert_eq!(steps, [format!("1.1 menu 8@a [2] {choice} 2")]);
    }
}

#[tokio::test(start_paused = true)]
async fn test_direction_is_not_known_without_the_trunks() {
    let mut calls = Calls::new();
    calls.tracer = Tracer::new(Vec::new());
    calls.read(&["Newchannel|C 1.8"]);
    assert_eq!(calls.tracer.call("1.1").unwrap().direction(), None);
}

#[tokio::test(start_paused = true)]
async fn test_calls_that_are_over_come_before_the_end_of_the_updates() {
    let channel = "|Channel: PJSIP/1-01|Uniqueid: 1|Linkedid: 1";
    let events = ["Newchannel", "Hangup"].map(|name| update(&format!("Event: {name}{channel}")));
    let updates = tokio_stream::iter(events);
    // The trunks do not depend on the order.
    let mut live = Live::new(Manager::new(), updates)
        .trunks(["PJSIP/1"])
        .calls();
    let mut last = None;
    while let Some(change) = live.next().await {
        last = Some(change);
    }
    let Some(Change::CallEnded { call }) = last else {
        panic!("no call: {last:?}");
    };
    assert_eq!(call.direction(), Some(Direction::Inbound));
    assert_eq!(live.next().await, None);
    // Without `calls`, the trunks do not follow them.
    let mut live = Live::new(Manager::new(), tokio_stream::pending::<Update>()).trunks(["a"]);
    live.read(update(&format!("Event: Newchannel{channel}")));
    assert_eq!(live.state().calls().count(), 0);
}

#[tokio::test(start_paused = true)]
async fn test_calls_of_a_logged_in_agent_are_not_joined() {
    for login in [
        "AgentLogin|C 9.1|Agent: 100",
        "Newexten|C 9.1|Context: a|Exten: s|Priority: 1|Application: AgentLogin",
        "CoreShowChannel|C 9.1|Application: AgentLogin",
    ] {
        let mut calls = Calls::new();
        calls.read(&["Newchannel|C 9.1", login]);
        // The server gives the `linkedid` of the agent to each caller.
        for caller in ["9.2", "9.3"] {
            calls.read(&[
                &format!("Newchannel|C {caller}"),
                "BridgeEnter|C 9.1|BridgeUniqueid: b",
                &format!("BridgeEnter|C {caller}<9.1|BridgeUniqueid: b"),
                &format!("BridgeLeave|C {caller}<9.1|BridgeUniqueid: b"),
                "BridgeLeave|C 9.1|BridgeUniqueid: b",
                // And to the channels that the caller calls after that.
                &format!("Newchannel|C 1.{caller}<9.1"),
                &format!("Hangup|C 1.{caller}<9.1|Cause: 16"),
                &format!("Hangup|C {caller}<9.1|Cause: 16"),
            ]);
            let call = calls.end().await;
            assert_eq!(
                (call.id.as_str(), call.channels.len()),
                (caller, 2),
                "{login}"
            );
            assert_eq!(steps(&call), [format!("{caller} talk {caller} 1")]);
        }
        assert_eq!(calls.tracer.call("9.1").unwrap().channels.len(), 1);
    }
}

#[tokio::test(start_paused = true)]
async fn test_unique_id_can_be_used_again_at_once() {
    let mut calls = Calls::new();
    calls.read(&[
        "Newchannel|C 1.1",
        "Hangup|C 1.1|Cause: 17",
        "Newchannel|C 1.1",
    ]);
    let first = calls.end().await;
    assert_eq!(first.caller().unwrap().cause, Some(17));
    let second = calls.read(&["Hangup|C 1.1|Cause: 16"]).end().await;
    assert_eq!(second.caller().unwrap().cause, Some(16));

    // The rest of the call goes on.
    let mut calls = Calls::new();
    calls.read(&[
        "Newchannel|C 1.1",
        "Newchannel|C 1.2",
        "Hangup|C 1.2|Cause: 17",
    ]);
    calls.read(&["Newchannel|C 1.2", "Hangup|C 1.1|Cause: 16"]);
    assert!(calls.tracer.finish_at().is_none());
    assert_eq!(
        calls
            .read(&["Hangup|C 1.2|Cause: 16"])
            .end()
            .await
            .channels
            .len(),
        2
    );
}

#[tokio::test(start_paused = true)]
async fn test_calls_are_over_at_the_end_of_the_updates_after_one_that_went_on() {
    let mut calls = Calls::new();
    calls.read(&[
        "Newchannel|C 9.1",
        "Hangup|C 9.1|Cause: 16",
        "Newchannel|C 9.2<9.1",
    ]);
    calls.read(&["Newchannel|C 1.1", "Hangup|C 1.1|Cause: 16"]);
    calls.tracer.hurry();
    let finished = calls.tracer.finish();
    assert_eq!(finished.len(), 1, "{finished:?}");
    assert_eq!(finished[0].id, "1.1");
}

#[tokio::test(start_paused = true)]
async fn test_channel_of_a_joined_call_is_found_by_its_first_id() {
    let mut calls = Calls::new();
    // The channel 9.7 ended before the connection, and 9.1 started before 9.2.
    calls.read(&[
        "Newchannel|C 9.1",
        "Newchannel|C 9.2<9.7",
        "BridgeLeave|C 9.1<9.7|BridgeUniqueid: b",
    ]);
    assert_eq!(calls.tracer.call("9.1").unwrap().joined, ["9.7"]);
    calls.read(&["Newchannel|C 9.3<9.7"]);
    assert_eq!(calls.tracer.calls().count(), 1);
    assert_eq!(calls.tracer.call("9.1").unwrap().channels.len(), 3);
}

#[tokio::test(start_paused = true)]
async fn test_talk_goes_on_when_a_channel_takes_the_place_of_another() {
    let mut calls = Calls::new();
    calls
        .read(&DIAL)
        .read(&TALK)
        .read(&["Newchannel|C 1.3", END[0]]);
    // At the same time, as when a `Local` is not needed anymore.
    calls.now -= 1;
    calls.read(&["BridgeEnter|C 1.3|BridgeUniqueid: b"]);
    let call = calls.tracer.call("1.1").unwrap();
    assert_eq!(steps(call)[1..], ["1.2 talk 1.2+1.1+1.3 ?"]);
    let Activity::Talk { participants, .. } = &call.steps[1].activity else {
        panic!("no talk");
    };
    let is_inside: Vec<_> = participants
        .iter()
        .map(|inside| inside.left.is_none())
        .collect();
    assert_eq!(is_inside, [false, true, true]);
    // Later, it is another talk.
    calls.read(&["BridgeLeave|C 1.3|BridgeUniqueid: b", "Newchannel|C 1.4"]);
    calls.read(&["BridgeEnter|C 1.4|BridgeUniqueid: b"]);
    assert_eq!(steps(calls.tracer.call("1.1").unwrap()).len(), 3);
}

#[tokio::test(start_paused = true)]
async fn test_customer_is_not_told_about_the_joined_calls_of_others() {
    let mut live = Live::new(Manager::new(), tokio_stream::pending::<Update>()).calls();
    live = live.tenant(crate::Tenant::new("acme"));
    let channel = |name: &str, id: u32, linkedid: u32| {
        format!(
            "|Channel: PJSIP/{name}-{id}-01|Uniqueid: {id}|Linkedid: {linkedid}|BridgeUniqueid: b"
        )
    };
    for (name, expected) in [("beta", 0), ("acme", 2)] {
        live.read(update(&format!("Event: Newchannel{}", channel(name, 1, 1))));
        live.read(update(&format!("Event: Newchannel{}", channel(name, 2, 2))));
        live.changes.clear();
        live.read(update(&format!(
            "Event: BridgeLeave{}",
            channel(name, 2, 1)
        )));
        let calls = live
            .changes
            .iter()
            .filter(|change| matches!(change, Change::Call { .. }));
        assert!(calls.count() >= expected.min(1), "{name}");
        assert_eq!(
            live.changes.is_empty(),
            expected == 0,
            "{name}: {:?}",
            live.changes
        );
        live = Live::new(Manager::new(), tokio_stream::pending::<Update>()).calls();
        live = live.tenant(crate::Tenant::new("acme"));
    }
}

#[tokio::test(start_paused = true)]
async fn test_call_can_be_joined_more_than_once() {
    let mut calls = Calls::new();
    calls.read(&["Newchannel|C 9.0", "Newchannel|C 9.1", "Newchannel|C 9.2"]);
    calls.read(&[
        "Unhold|C 9.2<9.1",
        "Unhold|C 9.1<9.0",
        "Hangup|C 9.2<9.0|Cause: 16",
    ]);
    let call = calls.tracer.call("9.0").unwrap();
    assert_eq!(call.joined, ["9.1", "9.2"]);
    assert!(calls.tracer.call_of_id("9.2").is_some());
}

#[tokio::test(start_paused = true)]
async fn test_callers_of_an_agent_that_are_up_at_once_are_not_joined() {
    let mut calls = Calls::new();
    calls.read(&["Newchannel|C 9.1", "AgentLogin|C 9.1|Agent: 100"]);
    calls.read(&["Newchannel|C 9.2", "Unhold|C 9.2<9.1"]);
    // The agent transferred the first one, and takes another one.
    calls.read(&["Newchannel|C 9.3", "Unhold|C 9.3<9.1", "Unhold|C 9.2<9.1"]);
    // Whose call it is, is the one that did something last.
    calls.read(&["Newchannel|C 1.4<9.1"]);
    assert_eq!(calls.tracer.call("9.2").unwrap().channels.len(), 2);
    // The callers keep the ID of the agent, also after the agent goes.
    calls.read(&[
        "AgentLogoff|C 9.1|Agent: 100",
        "Unhold|C 9.3<9.1",
        "Hangup|C 9.1|Cause: 16",
    ]);
    assert_eq!(calls.end().await.id, "9.1");
    calls.read(&["Unhold|C 9.2<9.1", "Unhold|C 9.3<9.1"]);
    assert_eq!(calls.tracer.calls().count(), 2);
    assert!(calls.tracer.calls().all(|call| call.joined.is_empty()));
}

#[tokio::test(start_paused = true)]
async fn test_caller_that_waited_for_the_login_is_not_joined_to_the_next_one() {
    let mut calls = Calls::new();
    calls.read(&[
        "Newchannel|C 9.0",
        "Newchannel|C 9.1",
        "AgentLogin|C 9.1|Agent: 100",
    ]);
    // The oldest ID is the one of the caller, and the agent keeps it for the next one.
    calls.read(&[
        "Unhold|C 9.1<9.0",
        "Newchannel|C 9.2",
        "Unhold|C 9.2<9.0",
        "Unhold|C 9.0",
    ]);
    calls.read(&["Newchannel|C 1.3<9.0"]);
    assert_eq!(calls.tracer.call("9.0").unwrap().channels.len(), 2);
    // Also after the first one ends.
    calls.read(&["Hangup|C 1.3<9.0|Cause: 16", "Hangup|C 9.0|Cause: 16"]);
    assert_eq!(calls.end().await.id, "9.0");
    calls.read(&[
        "Newchannel|C 9.3",
        "Unhold|C 9.3<9.0",
        "Unhold|C 9.2<9.0",
        "Newchannel|C 1.4<9.0",
    ]);
    assert_eq!(calls.tracer.calls().count(), 3);
    assert_eq!(calls.tracer.call("9.2").unwrap().channels.len(), 2);
    for id in ["9.1<9.0", "9.2<9.0", "1.4<9.0", "9.3<9.0"] {
        calls.read(&[&format!("Hangup|C {id}|Cause: 16")]);
    }
    tokio::time::sleep_until(calls.tracer.finish_at().unwrap()).await;
    assert_eq!(calls.tracer.finish().len(), 3);
    assert_eq!(calls.tracer.size(), 0);

    // The first one goes on after the agent.
    let mut calls = Calls::new();
    calls.read(&[
        "Newchannel|C 9.0",
        "Newchannel|C 9.1",
        "AgentLogin|C 9.1|Agent: 100",
    ]);
    calls.read(&["Unhold|C 9.1<9.0", "Newchannel|C 9.2", "Unhold|C 9.2<9.0"]);
    calls.read(&["Hangup|C 9.1<9.0|Cause: 16"]);
    assert_eq!(calls.end().await.id, "9.1");
    calls.read(&["Unhold|C 9.2<9.0", "Unhold|C 9.0"]);
    assert_eq!(calls.tracer.calls().count(), 2);
}

#[tokio::test(start_paused = true)]
async fn test_channel_alone_in_a_bridge_does_not_talk() {
    let mut calls = Calls::new();
    let shown = "CoreShowChannel|C 1.1|BridgeId: b";
    // The second one is after a `refresh`.
    calls.read(&["Newchannel|C 1.1", shown, shown]);
    calls.read(&["BridgeLeave|C 1.1|BridgeUniqueid: b", "Hangup|C 1.1"]);
    assert_eq!(steps(&calls.end().await), [""; 0]);
}

#[tokio::test(start_paused = true)]
async fn test_event_of_the_dialplan_is_a_step() {
    let mut calls = Calls::new();
    calls.read(&[
        "Newchannel|C 1.1",
        "UserEvent|C 1.1|UserEvent: Menu|Option: 2",
        // It has no channel, only a field with this name.
        "UserEvent|UserEvent: Ticket|C 9.1",
        "Hangup|C 1.1",
    ]);
    let call = calls.end().await;
    assert_eq!(steps(&call), ["1.1 event Menu [Option=2] 0"]);
    assert_eq!(calls.tracer.calls().count(), 0);
}
