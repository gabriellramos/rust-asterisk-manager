//! Types for the events of queues, calls, bridges and transfers.
//!
//! They are made from an [`AmiMessage`], which comes from
//! [`Manager::messages_stream`](crate::Manager::messages_stream) and still has every
//! header.
//!
//! ```rust,no_run
//! # async fn example(manager: asterisk_manager::Manager) {
//! use asterisk_manager::{events::Event, Update};
//! use tokio_stream::StreamExt;
//!
//! let mut updates = manager.messages_stream().await;
//! while let Some(update) = updates.next().await {
//!     let Update::Message(message) = update else { continue };
//!     match Event::from(&message) {
//!         Event::AgentConnect(event) => {
//!             println!("{} waited {:?}", event.queue, event.hold_time);
//!         }
//!         Event::Hangup(event) => println!("{}: {:?}", event.channel.name, event.cause),
//!         // The other events, also the ones without a type.
//!         _ => println!("{}", message.name()),
//!     }
//! }
//! # }
//! ```

use crate::AmiMessage;
use std::str::FromStr;
use std::time::{Duration, SystemTime};

/// An event with its type. The conversion never fails.
///
/// An optional field is `None` if the server did not send it, or sent something that is
/// not valid for it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    Newchannel(ChannelEvent),
    Newstate(ChannelEvent),
    NewConnectedLine(ChannelEvent),
    Hangup(Hangup),
    Hold(ChannelEvent),
    Unhold(ChannelEvent),
    /// A channel starts to call another one.
    DialBegin(Dial),
    /// Something changed in the call, such as `RINGING` in its status.
    DialState(Dial),
    /// The call was answered or failed, as its status says.
    DialEnd(Dial),
    OriginateResponse(OriginateResponse),
    BridgeCreate(BridgeEvent),
    BridgeDestroy(BridgeEvent),
    /// Two bridges become one, as in an attended transfer.
    BridgeMerge(BridgeMerge),
    BridgeEnter(BridgeChannel),
    BridgeLeave(BridgeChannel),
    BlindTransfer(Box<BlindTransfer>),
    AttendedTransfer(Box<AttendedTransfer>),
    QueueCallerJoin(QueueCaller),
    /// The caller left the queue: an agent answered, or the caller gave up, which
    /// `QueueCallerAbandon` says.
    QueueCallerLeave(QueueCaller),
    QueueCallerAbandon(QueueCallerAbandon),
    /// The queue calls an agent.
    AgentCalled(Agent),
    /// An agent answered.
    AgentConnect(AgentConnect),
    /// The call with an agent ended.
    AgentComplete(AgentComplete),
    AgentRingNoAnswer(AgentRingNoAnswer),
    /// The agent hung up while listening to the announcement, before the caller.
    AgentDump(Agent),
    QueueMemberAdded(QueueMember),
    QueueMemberRemoved(QueueMember),
    QueueMemberPause(QueueMember),
    QueueMemberPenalty(QueueMember),
    QueueMemberRinginuse(QueueMember),
    QueueMemberStatus(QueueMember),
    /// An event without a type in this version, or without a header that its type
    /// needs. Later versions can add types, so do not depend on an event being here:
    /// use [`AmiMessage::name`].
    Other,
}

/// A channel in an event, as it was when the event was sent.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Channel {
    /// Such as `PJSIP/100-00000001`. It can change: use `uniqueid` to follow a channel.
    pub name: String,
    pub uniqueid: String,
    /// The `uniqueid` of the first channel of the call.
    pub linkedid: Option<String>,
    /// The number of the state: 4 is ringing, 6 is up.
    pub state: Option<u32>,
    /// Such as `Ringing` or `Up`.
    pub state_description: Option<String>,
    pub caller_id_number: Option<String>,
    pub caller_id_name: Option<String>,
    pub connected_line_number: Option<String>,
    pub connected_line_name: Option<String>,
    pub language: Option<String>,
    pub account_code: Option<String>,
    pub context: Option<String>,
    pub extension: Option<String>,
    pub priority: Option<i32>,
    /// The variables of `channelvars`, in `manager.conf`, with their names.
    pub variables: Vec<(String, String)>,
}

/// A bridge in an event, which connects the audio of its channels.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Bridge {
    pub uniqueid: String,
    /// Such as `basic`.
    pub bridge_type: Option<String>,
    /// Such as `simple_bridge`.
    pub technology: Option<String>,
    pub creator: Option<String>,
    pub name: Option<String>,
    pub channel_count: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChannelEvent {
    pub channel: Channel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Hangup {
    pub channel: Channel,
    /// The Q.850 cause: 16 is a normal clearing, 17 is busy.
    pub cause: Option<u32>,
    pub cause_description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Dial {
    /// Who calls. It is `None` when the server calls by itself, as in an `Originate` or
    /// in the second call of an attended transfer.
    pub caller: Option<Channel>,
    /// Who is called.
    pub destination: Channel,
    /// What was called, such as `100` for `PJSIP/100`. Only in `DialBegin`.
    pub dial_string: Option<String>,
    /// Such as `ANSWER`, `BUSY`, `NOANSWER` or `CANCEL`. Not in `DialBegin`.
    pub status: Option<String>,
    /// Where the call was forwarded to.
    pub forward: Option<String>,
}

/// The result of an `Originate` with `Async`. It can come before the `Newchannel` of the
/// call.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct OriginateResponse {
    /// The one of the action.
    pub action_id: Option<String>,
    /// Whether the call was answered.
    pub success: bool,
    /// The channel, or what was called if there is none.
    pub channel: String,
    pub uniqueid: Option<String>,
    /// Why it ended: 4 is answered, 5 is busy, 3 is not answered.
    pub reason: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct BridgeEvent {
    pub bridge: Bridge,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct BridgeMerge {
    /// The bridge that remains.
    pub to: Bridge,
    /// The bridge whose channels move to the other one.
    pub from: Bridge,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct BridgeChannel {
    pub bridge: Bridge,
    pub channel: Channel,
    /// The `uniqueid` of the channel that this one replaces. Only in `BridgeEnter`.
    pub swap_uniqueid: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct BlindTransfer {
    /// `Success`, or why it failed.
    pub result: Option<String>,
    pub transferer: Channel,
    pub transferee: Option<Channel>,
    pub bridge: Option<Bridge>,
    /// Where to.
    pub context: Option<String>,
    pub extension: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AttendedTransfer {
    /// `Success`, or why it failed.
    pub result: Option<String>,
    /// The channel of the transferer in the first call.
    pub original_transferer: Channel,
    /// The channel of the transferer in the call with the target.
    pub second_transferer: Channel,
    pub transferee: Option<Channel>,
    /// The server may omit it when the transferer ends the transfer by hanging up. It
    /// is then the channel that enters the original bridge after the `BridgeMerge`.
    pub target: Option<Channel>,
    pub original_bridge: Option<Bridge>,
    pub second_bridge: Option<Bridge>,
    /// Such as `Bridge`, `App` or `Fail`.
    pub destination_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct QueueCaller {
    pub queue: String,
    pub caller: Channel,
    /// The place of the caller, from 1.
    pub position: Option<u32>,
    /// How many callers are in the queue after the event.
    pub count: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct QueueCallerAbandon {
    pub queue: String,
    pub caller: Channel,
    pub position: Option<u32>,
    pub original_position: Option<u32>,
    pub hold_time: Option<Duration>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Agent {
    pub queue: String,
    /// Such as `PJSIP/100`.
    pub interface: String,
    pub member_name: Option<String>,
    pub caller: Option<Channel>,
    pub agent: Option<Channel>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AgentConnect {
    pub queue: String,
    /// Such as `PJSIP/100`.
    pub interface: String,
    pub member_name: Option<String>,
    pub caller: Option<Channel>,
    pub agent: Option<Channel>,
    /// How long the caller waited.
    pub hold_time: Option<Duration>,
    /// How long the agent took to answer, in whole seconds.
    pub ring_time: Option<Duration>,
}

/// The server omits a channel that no longer exists, so do not depend on `caller` or
/// `agent` to end a call: use the `Hangup` of its channel.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AgentComplete {
    pub queue: String,
    /// Such as `PJSIP/100`.
    pub interface: String,
    pub member_name: Option<String>,
    pub caller: Option<Channel>,
    pub agent: Option<Channel>,
    /// How long the caller waited.
    pub hold_time: Option<Duration>,
    pub talk_time: Option<Duration>,
    /// Who ended it: `caller`, `agent` or `transfer`.
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AgentRingNoAnswer {
    pub queue: String,
    /// Such as `PJSIP/100`.
    pub interface: String,
    pub member_name: Option<String>,
    pub caller: Option<Channel>,
    pub agent: Option<Channel>,
    pub ring_time: Option<Duration>,
}

/// A member of a queue, as it is after the event.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct QueueMember {
    pub queue: String,
    /// Such as `PJSIP/100`.
    pub interface: String,
    pub member_name: Option<String>,
    pub state_interface: Option<String>,
    /// `dynamic`, `realtime` or `static`.
    pub membership: Option<String>,
    pub penalty: Option<u32>,
    pub calls_taken: Option<u32>,
    /// When the last call ended. `None` if there was none.
    pub last_call: Option<SystemTime>,
    pub last_pause: Option<SystemTime>,
    pub login_time: Option<SystemTime>,
    pub in_call: Option<bool>,
    /// The state of the device: 1 is not in use, 2 is in use, 5 is unavailable, 6 is
    /// ringing.
    pub status: Option<u32>,
    pub paused: Option<bool>,
    pub paused_reason: Option<String>,
    pub ring_in_use: Option<bool>,
    pub wrapup_time: Option<Duration>,
}

impl From<&AmiMessage> for Event {
    fn from(message: &AmiMessage) -> Self {
        Self::parse(message).unwrap_or(Self::Other)
    }
}

impl Event {
    /// `None` if the event has no type, or lacks a header that its type needs.
    fn parse(message: &AmiMessage) -> Option<Self> {
        let channel = |prefix| Channel::parse(message, prefix);
        let bridge = |prefix| Bridge::parse(message, prefix);
        let text = |name| text(message, name);
        let seconds = |name| number(message, name).map(Duration::from_secs);
        let event = match message.name() {
            "Newchannel" => Self::Newchannel(ChannelEvent::parse(message)?),
            "Newstate" => Self::Newstate(ChannelEvent::parse(message)?),
            "NewConnectedLine" => Self::NewConnectedLine(ChannelEvent::parse(message)?),
            "Hold" => Self::Hold(ChannelEvent::parse(message)?),
            "Unhold" => Self::Unhold(ChannelEvent::parse(message)?),
            "Hangup" => Self::Hangup(Hangup {
                channel: channel("")?,
                cause: number(message, "Cause"),
                cause_description: text("Cause-txt"),
            }),
            "DialBegin" => Self::DialBegin(Dial::parse(message)?),
            "DialState" => Self::DialState(Dial::parse(message)?),
            "DialEnd" => Self::DialEnd(Dial::parse(message)?),
            "OriginateResponse" => Self::OriginateResponse(OriginateResponse {
                action_id: text("ActionID"),
                success: text("Response")? == "Success",
                channel: text("Channel")?,
                uniqueid: text("Uniqueid"),
                reason: number(message, "Reason"),
            }),
            "BridgeCreate" => Self::BridgeCreate(BridgeEvent {
                bridge: bridge("")?,
            }),
            "BridgeDestroy" => Self::BridgeDestroy(BridgeEvent {
                bridge: bridge("")?,
            }),
            "BridgeMerge" => Self::BridgeMerge(BridgeMerge {
                to: bridge("To")?,
                from: bridge("From")?,
            }),
            "BridgeEnter" => Self::BridgeEnter(BridgeChannel::parse(message)?),
            "BridgeLeave" => Self::BridgeLeave(BridgeChannel::parse(message)?),
            "BlindTransfer" => Self::BlindTransfer(Box::new(BlindTransfer {
                result: text("Result"),
                transferer: channel("Transferer")?,
                transferee: channel("Transferee"),
                bridge: bridge(""),
                context: text("Context"),
                extension: text("Extension"),
            })),
            "AttendedTransfer" => Self::AttendedTransfer(Box::new(AttendedTransfer {
                result: text("Result"),
                original_transferer: channel("OrigTransferer")?,
                second_transferer: channel("SecondTransferer")?,
                transferee: channel("Transferee"),
                target: channel("TransferTarget"),
                original_bridge: bridge("Orig"),
                second_bridge: bridge("Second"),
                destination_type: text("DestType"),
            })),
            "QueueCallerJoin" => Self::QueueCallerJoin(QueueCaller::parse(message)?),
            "QueueCallerLeave" => Self::QueueCallerLeave(QueueCaller::parse(message)?),
            "QueueCallerAbandon" => Self::QueueCallerAbandon(QueueCallerAbandon {
                queue: text("Queue")?,
                caller: channel("")?,
                position: number(message, "Position"),
                original_position: number(message, "OriginalPosition"),
                hold_time: seconds("HoldTime"),
            }),
            "AgentCalled" => Self::AgentCalled(Agent::parse(message)?),
            "AgentDump" => Self::AgentDump(Agent::parse(message)?),
            "AgentConnect" => Self::AgentConnect(AgentConnect {
                queue: text("Queue")?,
                interface: text("Interface")?,
                member_name: text("MemberName"),
                caller: channel(""),
                agent: channel("Dest"),
                hold_time: seconds("HoldTime"),
                ring_time: seconds("RingTime"),
            }),
            "AgentComplete" => Self::AgentComplete(AgentComplete {
                queue: text("Queue")?,
                interface: text("Interface")?,
                member_name: text("MemberName"),
                caller: channel(""),
                agent: channel("Dest"),
                hold_time: seconds("HoldTime"),
                talk_time: seconds("TalkTime"),
                reason: text("Reason"),
            }),
            "AgentRingNoAnswer" => Self::AgentRingNoAnswer(AgentRingNoAnswer {
                queue: text("Queue")?,
                interface: text("Interface")?,
                member_name: text("MemberName"),
                caller: channel(""),
                agent: channel("Dest"),
                // The only one in milliseconds.
                ring_time: number(message, "RingTime").map(Duration::from_millis),
            }),
            "QueueMemberAdded" => Self::QueueMemberAdded(QueueMember::parse(message)?),
            "QueueMemberRemoved" => Self::QueueMemberRemoved(QueueMember::parse(message)?),
            "QueueMemberPause" => Self::QueueMemberPause(QueueMember::parse(message)?),
            "QueueMemberPenalty" => Self::QueueMemberPenalty(QueueMember::parse(message)?),
            "QueueMemberRinginuse" => Self::QueueMemberRinginuse(QueueMember::parse(message)?),
            "QueueMemberStatus" => Self::QueueMemberStatus(QueueMember::parse(message)?),
            _ => return None,
        };
        Some(event)
    }
}

impl Channel {
    fn parse(message: &AmiMessage, prefix: &str) -> Option<Self> {
        let header = |name| format!("{prefix}{name}");
        let text = |name| text(message, &header(name));
        let variable = |variable: &str| {
            let (name, value) = variable.split_once('=')?;
            Some((name.to_string(), value.to_string()))
        };
        Some(Self {
            name: text("Channel")?,
            uniqueid: text("Uniqueid")?,
            linkedid: text("Linkedid"),
            state: number(message, &header("ChannelState")),
            state_description: text("ChannelStateDesc"),
            caller_id_number: text("CallerIDNum"),
            caller_id_name: text("CallerIDName"),
            connected_line_number: text("ConnectedLineNum"),
            connected_line_name: text("ConnectedLineName"),
            language: text("Language"),
            account_code: text("AccountCode"),
            context: text("Context"),
            extension: text("Exten"),
            priority: number(message, &header("Priority")),
            variables: message
                .get_all(&header("ChanVariable"))
                .filter_map(variable)
                .collect(),
        })
    }
}

impl Bridge {
    fn parse(message: &AmiMessage, prefix: &str) -> Option<Self> {
        let header = |name| format!("{prefix}Bridge{name}");
        let text = |name| text(message, &header(name));
        Some(Self {
            uniqueid: text("Uniqueid")?,
            bridge_type: text("Type"),
            technology: text("Technology"),
            creator: text("Creator"),
            name: text("Name"),
            channel_count: number(message, &header("NumChannels")),
        })
    }
}

impl ChannelEvent {
    fn parse(message: &AmiMessage) -> Option<Self> {
        let channel = Channel::parse(message, "")?;
        Some(Self { channel })
    }
}

impl Dial {
    fn parse(message: &AmiMessage) -> Option<Self> {
        Some(Self {
            caller: Channel::parse(message, ""),
            destination: Channel::parse(message, "Dest")?,
            dial_string: text(message, "DialString"),
            status: text(message, "DialStatus"),
            forward: text(message, "Forward"),
        })
    }
}

impl BridgeChannel {
    fn parse(message: &AmiMessage) -> Option<Self> {
        Some(Self {
            bridge: Bridge::parse(message, "")?,
            channel: Channel::parse(message, "")?,
            swap_uniqueid: text(message, "SwapUniqueid"),
        })
    }
}

impl QueueCaller {
    fn parse(message: &AmiMessage) -> Option<Self> {
        Some(Self {
            queue: text(message, "Queue")?,
            caller: Channel::parse(message, "")?,
            position: number(message, "Position"),
            count: number(message, "Count"),
        })
    }
}

impl Agent {
    fn parse(message: &AmiMessage) -> Option<Self> {
        Some(Self {
            queue: text(message, "Queue")?,
            interface: text(message, "Interface")?,
            member_name: text(message, "MemberName"),
            caller: Channel::parse(message, ""),
            agent: Channel::parse(message, "Dest"),
        })
    }
}

impl QueueMember {
    fn parse(message: &AmiMessage) -> Option<Self> {
        let time = |name| {
            let seconds = number(message, name).filter(|seconds| *seconds != 0)?;
            SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(seconds))
        };
        let flag = |name| match message.get(name)? {
            "0" => Some(false),
            "1" => Some(true),
            _ => None,
        };
        Some(Self {
            queue: text(message, "Queue")?,
            interface: text(message, "Interface")?,
            member_name: text(message, "MemberName"),
            state_interface: text(message, "StateInterface"),
            membership: text(message, "Membership"),
            penalty: number(message, "Penalty"),
            calls_taken: number(message, "CallsTaken"),
            last_call: time("LastCall"),
            last_pause: time("LastPause"),
            login_time: time("LoginTime"),
            in_call: flag("InCall"),
            status: number(message, "Status"),
            paused: flag("Paused"),
            paused_reason: text(message, "PausedReason"),
            ring_in_use: flag("Ringinuse"),
            wrapup_time: number(message, "Wrapuptime").map(Duration::from_secs),
        })
    }
}

/// The value of a header, unless it is empty or the server does not know it.
fn text(message: &AmiMessage, name: &str) -> Option<String> {
    let value = message.get(name)?;
    let known = !value.is_empty() && value != "<unknown>";
    known.then(|| value.to_string())
}

fn number<T: FromStr>(message: &AmiMessage, name: &str) -> Option<T> {
    message.get(name)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(text: &str) -> Event {
        Event::from(&AmiMessage::parse(&text.replace('\n', "\r\n")))
    }

    /// The headers of a channel, as the server sends them.
    fn channel(prefix: &str, id: &str) -> String {
        [
            format!("Channel: PJSIP/{id}").as_str(),
            "ChannelState: 6",
            "ChannelStateDesc: Up",
            "CallerIDNum: 100",
            "CallerIDName: <unknown>",
            "ConnectedLineNum: <unknown>",
            "ConnectedLineName: ",
            "Language: en",
            "AccountCode: ",
            "Context: default",
            "Exten: 200",
            "Priority: 1",
            format!("Uniqueid: {id}").as_str(),
            "Linkedid: 1.0",
            "ChanVariable: A=1=2",
            "ChanVariable: B=",
        ]
        .map(|header| format!("{prefix}{header}\n"))
        .concat()
    }

    #[test]
    fn test_channel_has_every_header() {
        let text = format!("Event: Newchannel\n{}\n", channel("", "1.1"));
        let Event::Newchannel(event) = event(&text) else {
            panic!("no type");
        };
        let some = |value: &str| Some(value.to_string());
        let pair = |name: &str, value: &str| (name.to_string(), value.to_string());
        let expected = Channel {
            name: "PJSIP/1.1".to_string(),
            uniqueid: "1.1".to_string(),
            linkedid: some("1.0"),
            state: Some(6),
            state_description: some("Up"),
            caller_id_number: some("100"),
            caller_id_name: None,
            connected_line_number: None,
            connected_line_name: None,
            language: some("en"),
            account_code: None,
            context: some("default"),
            extension: some("200"),
            priority: Some(1),
            variables: vec![pair("A", "1=2"), pair("B", "")],
        };
        assert_eq!(event.channel, expected);
    }

    #[test]
    fn test_channels_have_their_own_prefix() {
        let text = format!(
            "Event: AttendedTransfer\nResult: Success\n{}{}{}{}OrigBridgeUniqueid: b1\n\
             OrigBridgeNumChannels: 2\nOrigBridgeName: <unknown>\nDestType: Bridge\n\
             DestBridgeUniqueid: b2\n\n",
            channel("OrigTransferer", "1"),
            channel("SecondTransferer", "2"),
            channel("Transferee", "3"),
            channel("TransferTarget", "4"),
        );
        let Event::AttendedTransfer(event) = event(&text) else {
            panic!("no type");
        };
        assert_eq!(event.original_transferer.uniqueid, "1");
        assert_eq!(event.second_transferer.uniqueid, "2");
        assert_eq!(event.transferee.unwrap().uniqueid, "3");
        assert_eq!(event.target.unwrap().uniqueid, "4");
        let bridge = event.original_bridge.unwrap();
        assert_eq!(bridge.uniqueid, "b1");
        assert_eq!((bridge.channel_count, bridge.name), (Some(2), None));
        assert_eq!(event.second_bridge, None);
        assert_eq!(event.destination_type.as_deref(), Some("Bridge"));

        let text = format!(
            "Event: BlindTransfer\nResult: Success\n{}{}BridgeUniqueid: b1\n\
             IsExternal: Yes\nContext: sales\nExtension: 300\n\n",
            channel("Transferer", "1"),
            channel("Transferee", "2"),
        );
        let Event::BlindTransfer(event) = super::tests::event(&text) else {
            panic!("no type");
        };
        assert_eq!(event.transferer.uniqueid, "1");
        assert_eq!(event.transferer.context.as_deref(), Some("default"));
        assert_eq!(event.transferee.unwrap().uniqueid, "2");
        assert_eq!(event.bridge.unwrap().uniqueid, "b1");
        assert_eq!(event.context.as_deref(), Some("sales"));
        assert_eq!(event.extension.as_deref(), Some("300"));
    }

    #[test]
    fn test_merge_has_both_bridges() {
        let text = "Event: BridgeMerge\nToBridgeUniqueid: b1\nToBridgeNumChannels: 1\n\
                    FromBridgeUniqueid: b2\nFromBridgeNumChannels: 2\n\n";
        let Event::BridgeMerge(event) = event(text) else {
            panic!("no type");
        };
        assert_eq!(
            (&*event.to.uniqueid, event.to.channel_count),
            ("b1", Some(1))
        );
        assert_eq!(
            (&*event.from.uniqueid, event.from.channel_count),
            ("b2", Some(2))
        );
    }

    #[test]
    fn test_channel_that_the_server_omits_is_none() {
        let headers = "Queue: sales\nInterface: PJSIP/1\nMemberName: Ana\nHoldTime: 3\n\
                       TalkTime: 5\nReason: caller\n\n";
        let Event::AgentComplete(event) = event(&format!("Event: AgentComplete\n{headers}")) else {
            panic!("no type");
        };
        assert_eq!((event.caller, event.agent), (None, None));
        assert_eq!(event.hold_time, Some(Duration::from_secs(3)));
        assert_eq!(event.talk_time, Some(Duration::from_secs(5)));
        assert_eq!(event.reason.as_deref(), Some("caller"));
    }

    #[test]
    fn test_ring_time_has_the_unit_of_each_event() {
        let headers = "Queue: sales\nInterface: PJSIP/1\nRingTime: 2000\n\n";
        let Event::AgentRingNoAnswer(missed) =
            event(&format!("Event: AgentRingNoAnswer\n{headers}"))
        else {
            panic!("no type");
        };
        assert_eq!(missed.ring_time, Some(Duration::from_secs(2)));
        let Event::AgentConnect(answered) = event(&format!("Event: AgentConnect\n{headers}"))
        else {
            panic!("no type");
        };
        assert_eq!(answered.ring_time, Some(Duration::from_secs(2000)));
    }

    #[test]
    fn test_member_has_flags_and_times() {
        let text = "Event: QueueMemberPause\nQueue: sales\nInterface: PJSIP/1\nPenalty: 3\n\
                    LastCall: 0\nLastPause: 1700000000\nInCall: 0\nStatus: 1\nPaused: 1\n\
                    PausedReason: \nRinginuse: 1\nWrapuptime: 7\n\n";
        let Event::QueueMemberPause(member) = event(text) else {
            panic!("no type");
        };
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        assert_eq!((member.last_call, member.last_pause), (None, Some(time)));
        let flags = (member.paused, member.in_call, member.ring_in_use);
        assert_eq!(flags, (Some(true), Some(false), Some(true)));
        assert_eq!((member.penalty, member.status), (Some(3), Some(1)));
        assert_eq!(member.wrapup_time, Some(Duration::from_secs(7)));
        assert_eq!((member.paused_reason, member.membership), (None, None));
    }

    #[test]
    fn test_invalid_values_are_none() {
        for value in ["-1", "x", "", "99999999999999999999999", "1.5"] {
            let text = format!(
                "Event: QueueMemberStatus\nQueue: a\nInterface: b\nPenalty: {value}\n\
                 LastCall: {value}\nPaused: {value}\nWrapuptime: {value}\n\n"
            );
            let Event::QueueMemberStatus(member) = event(&text) else {
                panic!("no type");
            };
            assert_eq!((member.penalty, member.last_call), (None, None));
            assert_eq!((member.paused, member.wrapup_time), (None, None));
        }
        // A valid number that no time can hold.
        let text = format!(
            "Event: QueueMemberStatus\nQueue: a\nInterface: b\nLastCall: {}\n\n",
            u64::MAX
        );
        assert!(matches!(event(&text), Event::QueueMemberStatus(member)
            if member.last_call.is_none()));
    }

    #[test]
    fn test_event_without_a_type_or_a_needed_header_is_other() {
        for text in [
            "\n",
            "Event: FullyBooted\nStatus: Fully Booted\n\n",
            "Event: Hangup\nChannel: PJSIP/1\n\n",
            "Event: AgentConnect\nQueue: sales\n\n",
            "Event: OriginateResponse\nResponse: Success\n\n",
        ] {
            assert_eq!(event(text), Event::Other, "{text}");
        }
    }
}
