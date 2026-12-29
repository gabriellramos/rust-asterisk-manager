//! Types for the events of queues, calls, bridges, transfers and devices.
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

#![warn(missing_docs)]

mod channels;
mod codes;
mod devices;
#[cfg(test)]
mod more_tests;
mod queues;
mod records;
mod rooms;
mod trunks;

pub use channels::{
    ChanSpy, ChannelTalkingStop, CoreShowChannel, Dtmf, HangupRequest, MusicOnHoldStart,
    NewAccountCode, NewCallerid, Newexten, Pickup, Rename, VarSet,
};
pub use codes::{ChannelState, HangupCause, OriginateReason};
pub use devices::{
    ContactList, ContactStatus, DeviceStateChange, EndpointList, ExtensionStatus, FullyBooted,
    ListDialplan, ModuleChange, PeerStatus, Shutdown, UserEvent,
};
pub use queues::{AgentLogin, AgentLogoff, Percentage, QueueEntry, QueueParams, QueueSummary};
pub use records::{Cdr, Cel, LocalTime};
pub use rooms::{
    ConfbridgeEvent, ConfbridgeList, ConfbridgeListRooms, ConfbridgeUser, ParkedCall, Parkinglot,
};
pub use trunks::{OutboundRegistrationDetail, Registry};

use crate::AmiMessage;
use std::str::FromStr;
use std::time::{Duration, SystemTime};

/// An event with its type. The conversion never fails.
///
/// An optional field is `None` if the server did not send it, or sent something that is
/// not valid for it.
///
/// The texts are the original ones. In the [`AmiMessage`], the names of the callers and
/// the variables have a `\` before each quote, `?` and `\`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    /// A channel was created.
    Newchannel(ChannelEvent),
    /// The state of a channel changed, for example to ringing or up.
    Newstate(ChannelEvent),
    /// The number or the name of the other side of a channel changed.
    NewConnectedLine(ChannelEvent),
    /// A channel ended.
    Hangup(ChannelHangup),
    /// A channel put the other side on hold.
    Hold(ChannelEvent),
    /// A channel took the other side off hold.
    Unhold(ChannelEvent),
    /// A channel starts to call another one.
    DialBegin(Box<Dial>),
    /// Something changed in the call, such as `RINGING` in its status.
    DialState(Box<Dial>),
    /// The call was answered or failed, as its status says.
    DialEnd(Box<Dial>),
    /// The result of an `Originate` with `Async`.
    OriginateResponse(OriginateResponse),
    /// A bridge was created.
    BridgeCreate(BridgeEvent),
    /// A bridge ended.
    BridgeDestroy(BridgeEvent),
    /// Two bridges become one, as in an attended transfer.
    BridgeMerge(BridgeMerge),
    /// A channel entered a bridge.
    BridgeEnter(BridgeChannel),
    /// A channel left a bridge.
    BridgeLeave(BridgeChannel),
    /// A transfer without talking to the target first.
    BlindTransfer(Box<BlindTransfer>),
    /// A transfer after a call to the target.
    AttendedTransfer(Box<AttendedTransfer>),
    /// A caller entered a queue.
    QueueCallerJoin(QueueCaller),
    /// The caller left the queue, for any reason. An agent answered only if there is an
    /// `AgentConnect` too.
    QueueCallerLeave(QueueCaller),
    /// No agent answered: the caller hung up, or the queue ended the wait, for example by its
    /// timeout or because it has no agents. The caller then goes on in the dialplan, so only
    /// what comes after tells one from the other. [`live::Call`](crate::live::Call) does it.
    QueueCallerAbandon(QueueCallerAbandon),
    /// The queue calls an agent.
    AgentCalled(Box<AgentCall>),
    /// An agent answered.
    AgentConnect(Box<AgentConnect>),
    /// The call with an agent ended.
    AgentComplete(Box<AgentComplete>),
    /// An agent did not answer.
    AgentRingNoAnswer(Box<AgentRingNoAnswer>),
    /// The agent hung up during the announcement, before talking to the caller.
    AgentDump(Box<AgentCall>),
    /// A member was added to a queue.
    QueueMemberAdded(QueueMember),
    /// A member was removed from a queue.
    QueueMemberRemoved(QueueMember),
    /// A member was paused, or its pause ended.
    QueueMemberPause(QueueMember),
    /// The penalty of a member changed.
    QueueMemberPenalty(QueueMember),
    /// Whether the queue calls a member that is in a call changed.
    QueueMemberRinginuse(QueueMember),
    /// The state of the device of a member changed, or its counters did.
    QueueMemberStatus(QueueMember),
    /// The state of a queue, in the answer of `QueueStatus`.
    QueueParams(QueueParams),
    /// A member of a queue, in the answer of `QueueStatus`. It has no `ring_in_use`.
    QueueMember(QueueMember),
    /// A caller in a queue, in the answer of `QueueStatus`.
    QueueEntry(QueueEntry),
    /// The totals of a queue, in the answer of `QueueSummary`.
    QueueSummary(QueueSummary),
    /// An agent of `agents.conf` logged in.
    AgentLogin(AgentLogin),
    /// An agent of `agents.conf` logged off.
    AgentLogoff(AgentLogoff),
    /// A channel started a step of the dialplan.
    Newexten(Newexten),
    /// The number or the name of a channel changed.
    NewCallerid(NewCallerid),
    /// The account code of a channel changed.
    NewAccountCode(NewAccountCode),
    /// The device or the network asked a channel to end.
    HangupRequest(HangupRequest),
    /// The server asked a channel to end.
    SoftHangupRequest(HangupRequest),
    /// The name of a channel changed, as in some transfers.
    Rename(Rename),
    /// A variable changed. A busy server sends many of these.
    VarSet(VarSet),
    /// A key was pressed.
    DTMFBegin(Dtmf),
    /// A key was released.
    DTMFEnd(Dtmf),
    /// A channel started to listen to music on hold.
    MusicOnHoldStart(MusicOnHoldStart),
    /// The music on hold of a channel stopped.
    MusicOnHoldStop(ChannelEvent),
    /// Someone started to talk. Only if the dialplan uses `TALK_DETECT`.
    ChannelTalkingStart(ChannelEvent),
    /// Someone stopped talking. Only if the dialplan uses `TALK_DETECT`.
    ChannelTalkingStop(ChannelTalkingStop),
    /// A channel answered the call of another one.
    Pickup(Box<Pickup>),
    /// The server records a channel.
    MixMonitorStart(ChannelEvent),
    /// A recording of a channel ended.
    MixMonitorStop(ChannelEvent),
    /// A supervisor hears a channel.
    ChanSpyStart(Box<ChanSpy>),
    /// A supervisor stopped hearing a channel.
    ChanSpyStop(Box<ChanSpy>),
    /// A channel, in the answer of `CoreShowChannels`.
    CoreShowChannel(CoreShowChannel),
    /// A device registered, or its availability changed.
    PeerStatus(PeerStatus),
    /// The status of an address of a PJSIP device changed.
    ContactStatus(ContactStatus),
    /// A PJSIP endpoint, in the answer of `PJSIPShowEndpoints`.
    EndpointList(EndpointList),
    /// A registered contact, in the answer of `PJSIPShowContacts`.
    ContactList(ContactList),
    /// The state of a device changed. The server only sends it with the module
    /// `res_manager_devicestate`.
    DeviceStateChange(DeviceStateChange),
    /// The state of an extension that has a hint changed.
    ExtensionStatus(ExtensionStatus),
    /// A line of the dialplan, in the answer of `ShowDialPlan`.
    ListDialplan(ListDialplan),
    /// The server is ready. It also comes after a login, if the server is ready then and
    /// the user can read the `system` events.
    FullyBooted(FullyBooted),
    /// The server is stopping.
    Shutdown(Shutdown),
    /// The server loaded a module, or tried to: see [`ModuleChange::status`].
    Load(ModuleChange),
    /// The server unloaded a module.
    Unload(ModuleChange),
    /// An event of an application or of the dialplan.
    UserEvent(UserEvent),
    /// The record of a call that ended. A call with transfers or with several agents has more
    /// than one: see [`Live::calls`](crate::live::Live::calls) for the whole of it.
    ///
    /// The server only sends it with the module `cdr_manager` and `enabled = yes` in
    /// `cdr_manager.conf`, to a user with the `cdr` class in the `read` option.
    Cdr(Box<Cdr>),
    /// A step of a call, for its record. The server writes the tenant as `TenantID` here, and
    /// not as in the other events: [`Cel::tenant_id`] has it. It only sends it with the module
    /// `cel_manager`, and with `enable = yes`, the `events` and `enabled = yes` in `[manager]`
    /// in `cel.conf`.
    CEL(Box<Cel>),
    /// A conference started, with its first user.
    ConfbridgeStart(ConfbridgeEvent),
    /// A conference ended.
    ConfbridgeEnd(ConfbridgeEvent),
    /// A user came to a conference.
    ConfbridgeJoin(Box<ConfbridgeUser>),
    /// A user left a conference.
    ConfbridgeLeave(Box<ConfbridgeUser>),
    /// A user was muted.
    ConfbridgeMute(Box<ConfbridgeUser>),
    /// A user is not muted anymore.
    ConfbridgeUnmute(Box<ConfbridgeUser>),
    /// A user started to talk, or stopped. Only with `talk_detection_events` in
    /// `confbridge.conf`.
    ConfbridgeTalking(Box<ConfbridgeUser>),
    /// The server records a conference.
    ConfbridgeRecord(ConfbridgeEvent),
    /// The recording of a conference ended.
    ConfbridgeStopRecord(ConfbridgeEvent),
    /// A user of a conference, in the answer of `ConfbridgeList`.
    ConfbridgeList(Box<ConfbridgeList>),
    /// A conference, in the answer of `ConfbridgeListRooms`.
    ConfbridgeListRooms(ConfbridgeListRooms),
    /// A call was parked, or is parked, in the answer of `ParkedCalls`.
    ParkedCall(Box<ParkedCall>),
    /// Somebody took a parked call.
    UnParkedCall(Box<ParkedCall>),
    /// Nobody took a parked call in time.
    ParkedCallTimeOut(Box<ParkedCall>),
    /// A parked call hung up.
    ParkedCallGiveUp(Box<ParkedCall>),
    /// Another channel took the place of a parked one, for example after a transfer.
    ParkedCallSwap(Box<ParkedCall>),
    /// A parking lot, in the answer of `Parkinglots`.
    Parkinglot(Parkinglot),
    /// The answer of a provider to the registration of a trunk. It comes with each renewal, also
    /// when nothing changes, and does not have the name of the registration: see
    /// [`OutboundRegistrationDetail::is_of`], or
    /// [`Live::registrations`](crate::live::Live::registrations), which does it.
    Registry(Registry),
    /// The registration of a trunk, in the answer of `PJSIPShowRegistrationsOutbound`.
    OutboundRegistrationDetail(OutboundRegistrationDetail),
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
    /// The ID of the channel, which does not change.
    pub uniqueid: String,
    /// The `uniqueid` of the first channel of the call.
    pub linkedid: Option<String>,
    /// The number of the state. [`ChannelState::from_number`] has its name.
    pub state: Option<u32>,
    /// Such as `Ringing` or `Up`.
    pub state_description: Option<String>,
    /// The number of the channel.
    pub caller_id_number: Option<String>,
    /// The name of the channel.
    pub caller_id_name: Option<String>,
    /// The number of the other side.
    pub connected_line_number: Option<String>,
    /// The name of the other side.
    pub connected_line_name: Option<String>,
    /// The language of the prompts, such as `en`.
    pub language: Option<String>,
    /// The account code, for billing.
    pub account_code: Option<String>,
    /// The context in the dialplan.
    pub context: Option<String>,
    /// The extension in the dialplan.
    pub extension: Option<String>,
    /// The priority in the dialplan.
    pub priority: Option<i32>,
    /// The tenant of the channel, for a server that several customers share. It is the
    /// `tenantid` of the PJSIP endpoint, or `CHANNEL(tenantid)` in the dialplan. Needs
    /// Asterisk 20.10, 21.5 or 22.
    pub tenant_id: Option<String>,
    /// The names and the values of the variables of `channelvars`, in `manager.conf`.
    pub variables: Vec<(String, String)>,
}

/// A bridge in an event, which connects the audio of its channels.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Bridge {
    /// The ID of the bridge.
    pub uniqueid: String,
    /// Such as `basic`.
    pub bridge_type: Option<String>,
    /// Such as `simple_bridge`.
    pub technology: Option<String>,
    /// The application that created it, if it says so.
    pub creator: Option<String>,
    /// The name that its creator gave it.
    pub name: Option<String>,
    /// How many channels it has after the event.
    pub channel_count: Option<u32>,
}

/// An event that only has a channel.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChannelEvent {
    /// The channel of the event.
    pub channel: Channel,
}

/// The end of a channel.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChannelHangup {
    /// The channel of the event.
    pub channel: Channel,
    /// The Q.850 cause. [`HangupCause::from_number`] has its name.
    pub cause: Option<u32>,
    /// Such as `Normal Clearing`.
    pub cause_description: Option<String>,
}

/// A call from a channel to another one.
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
    /// The ID of the channel.
    pub uniqueid: Option<String>,
    /// How it ended. [`OriginateReason::from_number`] has its name.
    pub reason: Option<u32>,
}

/// An event that only has a bridge.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct BridgeEvent {
    /// The bridge of the event.
    pub bridge: Bridge,
}

/// See [`Event::BridgeMerge`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct BridgeMerge {
    /// The bridge that remains.
    pub to: Bridge,
    /// The bridge whose channels move to the other one.
    pub from: Bridge,
}

/// A channel that enters or leaves a bridge.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct BridgeChannel {
    /// The bridge of the event.
    pub bridge: Bridge,
    /// The channel of the event.
    pub channel: Channel,
    /// The `uniqueid` of the channel that this one replaces. Only in `BridgeEnter`.
    pub swap_uniqueid: Option<String>,
}

/// See [`Event::BlindTransfer`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct BlindTransfer {
    /// `Success`, or why it failed.
    pub result: Option<String>,
    /// Who transfers.
    pub transferer: Channel,
    /// Who is transferred.
    pub transferee: Option<Channel>,
    /// The bridge of the call.
    pub bridge: Option<Bridge>,
    /// Where to.
    pub context: Option<String>,
    /// The extension of the target.
    pub extension: Option<String>,
}

/// See [`Event::AttendedTransfer`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AttendedTransfer {
    /// `Success`, or why it failed.
    pub result: Option<String>,
    /// The channel of the transferer in the first call.
    pub original_transferer: Channel,
    /// The channel of the transferer in the call with the target.
    pub second_transferer: Channel,
    /// Who is transferred.
    pub transferee: Option<Channel>,
    /// The server may omit it when the transferer ends the transfer by hanging up. It
    /// is then the channel that enters the original bridge after the `BridgeMerge`.
    pub target: Option<Channel>,
    /// The bridge of the first call.
    pub original_bridge: Option<Bridge>,
    /// The bridge of the call with the target.
    pub second_bridge: Option<Bridge>,
    /// Such as `Bridge`, `App` or `Fail`.
    pub destination_type: Option<String>,
}

/// A caller that enters or leaves a queue.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct QueueCaller {
    /// The name of the queue.
    pub queue: String,
    /// The channel of the caller.
    pub caller: Channel,
    /// The place of the caller, from 1.
    pub position: Option<u32>,
    /// How many callers are in the queue after the event.
    pub count: Option<u32>,
}

/// See [`Event::QueueCallerAbandon`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct QueueCallerAbandon {
    /// The name of the queue.
    pub queue: String,
    /// The channel of the caller.
    pub caller: Channel,
    /// The place of the caller, from 1.
    pub position: Option<u32>,
    /// The place that the caller had at first.
    pub original_position: Option<u32>,
    /// How long the caller waited.
    pub hold_time: Option<Duration>,
}

/// A call of a queue to an agent.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AgentCall {
    /// The name of the queue.
    pub queue: String,
    /// Such as `PJSIP/100`.
    pub interface: String,
    /// The name of the member, or its interface if it has none.
    pub member_name: Option<String>,
    /// The channel of the caller.
    pub caller: Option<Channel>,
    /// The channel of the agent.
    pub agent: Option<Channel>,
}

/// See [`Event::AgentConnect`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AgentConnect {
    /// The name of the queue.
    pub queue: String,
    /// Such as `PJSIP/100`.
    pub interface: String,
    /// The name of the member, or its interface if it has none.
    pub member_name: Option<String>,
    /// The channel of the caller.
    pub caller: Option<Channel>,
    /// The channel of the agent.
    pub agent: Option<Channel>,
    /// How long the caller waited.
    pub hold_time: Option<Duration>,
    /// How long the agent took to answer, in whole seconds. The server says 0 if the
    /// call of the queue to the agent has no timeout.
    pub ring_time: Option<Duration>,
}

/// The server omits a channel that no longer exists, so do not depend on `caller` or
/// `agent` to end a call: use the `Hangup` of its channel.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AgentComplete {
    /// The name of the queue.
    pub queue: String,
    /// Such as `PJSIP/100`.
    pub interface: String,
    /// The name of the member, or its interface if it has none.
    pub member_name: Option<String>,
    /// The channel of the caller.
    pub caller: Option<Channel>,
    /// The channel of the agent.
    pub agent: Option<Channel>,
    /// How long the caller waited.
    pub hold_time: Option<Duration>,
    /// How long the caller and the agent talked.
    pub talk_time: Option<Duration>,
    /// Who ended it: `caller`, `agent` or `transfer`.
    pub reason: Option<String>,
}

/// See [`Event::AgentRingNoAnswer`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AgentRingNoAnswer {
    /// The name of the queue.
    pub queue: String,
    /// Such as `PJSIP/100`.
    pub interface: String,
    /// The name of the member, or its interface if it has none.
    pub member_name: Option<String>,
    /// The channel of the caller.
    pub caller: Option<Channel>,
    /// The channel of the agent.
    pub agent: Option<Channel>,
    /// How long the agent rang.
    pub ring_time: Option<Duration>,
}

/// A member of a queue, as it is after the event.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct QueueMember {
    /// The name of the queue.
    pub queue: String,
    /// Such as `PJSIP/100`.
    pub interface: String,
    /// The name of the member, or its interface if it has none.
    pub member_name: Option<String>,
    /// The device whose state says if the member is available. The server sends the
    /// interface if there is no other.
    pub state_interface: Option<String>,
    /// `dynamic`, `realtime` or `static`. The answer of `QueueStatus` says `static` for
    /// a `realtime` member.
    pub membership: Option<String>,
    /// The queue calls the members with a lower penalty first.
    pub penalty: Option<u32>,
    /// How many calls of the queue the member answered.
    pub calls_taken: Option<u32>,
    /// When the last call ended. `None` if there was none.
    pub last_call: Option<SystemTime>,
    /// When the last pause started. `None` if there was none.
    pub last_pause: Option<SystemTime>,
    /// When the member was added.
    pub login_time: Option<SystemTime>,
    /// Whether the member is in a call of the queue.
    pub in_call: Option<bool>,
    /// The number of the state of the device.
    /// [`DeviceState::from_number`](crate::live::DeviceState::from_number) has its name.
    pub status: Option<u32>,
    /// Whether the queue does not call the member.
    pub paused: Option<bool>,
    /// Why it is paused.
    pub paused_reason: Option<String>,
    /// Whether the queue calls the member during another call.
    pub ring_in_use: Option<bool>,
    /// How long the member rests after each call. If it is zero, the time of the queue
    /// applies.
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
        let seconds = |name| seconds(message, name);
        let event = match message.name() {
            "Newchannel" => Self::Newchannel(ChannelEvent::parse(message)?),
            "Newstate" => Self::Newstate(ChannelEvent::parse(message)?),
            "NewConnectedLine" => Self::NewConnectedLine(ChannelEvent::parse(message)?),
            "Hold" => Self::Hold(ChannelEvent::parse(message)?),
            "Unhold" => Self::Unhold(ChannelEvent::parse(message)?),
            "Hangup" => Self::Hangup(ChannelHangup {
                channel: channel("")?,
                cause: number(message, "Cause"),
                cause_description: text("Cause-txt"),
            }),
            "DialBegin" => Self::DialBegin(Box::new(Dial::parse(message)?)),
            "DialState" => Self::DialState(Box::new(Dial::parse(message)?)),
            "DialEnd" => Self::DialEnd(Box::new(Dial::parse(message)?)),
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
            "AgentCalled" => Self::AgentCalled(Box::new(AgentCall::parse(message)?)),
            "AgentDump" => Self::AgentDump(Box::new(AgentCall::parse(message)?)),
            "AgentConnect" => {
                let call = AgentCall::parse(message)?;
                Self::AgentConnect(Box::new(AgentConnect {
                    queue: call.queue,
                    interface: call.interface,
                    member_name: call.member_name,
                    caller: call.caller,
                    agent: call.agent,
                    hold_time: seconds("HoldTime"),
                    ring_time: seconds("RingTime"),
                }))
            }
            "AgentComplete" => {
                let call = AgentCall::parse(message)?;
                Self::AgentComplete(Box::new(AgentComplete {
                    queue: call.queue,
                    interface: call.interface,
                    member_name: call.member_name,
                    caller: call.caller,
                    agent: call.agent,
                    hold_time: seconds("HoldTime"),
                    talk_time: seconds("TalkTime"),
                    reason: text("Reason"),
                }))
            }
            "AgentRingNoAnswer" => {
                let call = AgentCall::parse(message)?;
                Self::AgentRingNoAnswer(Box::new(AgentRingNoAnswer {
                    queue: call.queue,
                    interface: call.interface,
                    member_name: call.member_name,
                    caller: call.caller,
                    agent: call.agent,
                    // The only one in milliseconds.
                    ring_time: milliseconds(message, "RingTime"),
                }))
            }
            "QueueMemberAdded" => Self::QueueMemberAdded(QueueMember::parse(message)?),
            "QueueMemberRemoved" => Self::QueueMemberRemoved(QueueMember::parse(message)?),
            "QueueMemberPause" => Self::QueueMemberPause(QueueMember::parse(message)?),
            "QueueMemberPenalty" => Self::QueueMemberPenalty(QueueMember::parse(message)?),
            "QueueMemberRinginuse" => Self::QueueMemberRinginuse(QueueMember::parse(message)?),
            "QueueMemberStatus" => Self::QueueMemberStatus(QueueMember::parse(message)?),
            "QueueParams" => Self::QueueParams(QueueParams::parse(message)?),
            "QueueSummary" => Self::QueueSummary(QueueSummary::parse(message)?),
            "QueueEntry" => Self::QueueEntry(QueueEntry::parse(message)?),
            "AgentLogin" => Self::AgentLogin(AgentLogin::parse(message)?),
            "AgentLogoff" => Self::AgentLogoff(AgentLogoff::parse(message)?),
            "Newexten" => Self::Newexten(Newexten::parse(message)?),
            "NewAccountCode" => Self::NewAccountCode(NewAccountCode::parse(message)?),
            "HangupRequest" => Self::HangupRequest(HangupRequest::parse(message)?),
            "Rename" => Self::Rename(Rename::parse(message)?),
            "VarSet" => Self::VarSet(VarSet::parse(message)?),
            "MusicOnHoldStart" => Self::MusicOnHoldStart(MusicOnHoldStart::parse(message)?),
            "ChannelTalkingStop" => Self::ChannelTalkingStop(ChannelTalkingStop::parse(message)?),
            "CoreShowChannel" => Self::CoreShowChannel(CoreShowChannel::parse(message)?),
            "PeerStatus" => Self::PeerStatus(PeerStatus::parse(message)?),
            "EndpointList" => Self::EndpointList(EndpointList::parse(message)?),
            "ContactList" => Self::ContactList(ContactList::parse(message)?),
            "ContactStatus" => Self::ContactStatus(ContactStatus::parse(message)?),
            "DeviceStateChange" => Self::DeviceStateChange(DeviceStateChange::parse(message)?),
            "ListDialplan" => Self::ListDialplan(ListDialplan::parse(message)?),
            "ExtensionStatus" => Self::ExtensionStatus(ExtensionStatus::parse(message)?),
            "Cdr" => Self::Cdr(Box::new(Cdr::parse(message)?)),
            "CEL" => Self::CEL(Box::new(Cel::parse(message)?)),
            "ConfbridgeStart" => Self::ConfbridgeStart(ConfbridgeEvent::parse(message)?),
            "ConfbridgeEnd" => Self::ConfbridgeEnd(ConfbridgeEvent::parse(message)?),
            "ConfbridgeJoin" => Self::ConfbridgeJoin(Box::new(ConfbridgeUser::parse(message)?)),
            "ConfbridgeLeave" => Self::ConfbridgeLeave(Box::new(ConfbridgeUser::parse(message)?)),
            "ConfbridgeMute" => Self::ConfbridgeMute(Box::new(ConfbridgeUser::parse(message)?)),
            "ConfbridgeUnmute" => Self::ConfbridgeUnmute(Box::new(ConfbridgeUser::parse(message)?)),
            "ConfbridgeTalking" => {
                Self::ConfbridgeTalking(Box::new(ConfbridgeUser::parse(message)?))
            }
            "ConfbridgeRecord" => Self::ConfbridgeRecord(ConfbridgeEvent::parse(message)?),
            "ConfbridgeStopRecord" => Self::ConfbridgeStopRecord(ConfbridgeEvent::parse(message)?),
            "ConfbridgeList" => Self::ConfbridgeList(Box::new(ConfbridgeList::parse(message)?)),
            "ConfbridgeListRooms" => {
                Self::ConfbridgeListRooms(ConfbridgeListRooms::parse(message)?)
            }
            "ParkedCall" => Self::ParkedCall(Box::new(ParkedCall::parse(message)?)),
            "UnParkedCall" => Self::UnParkedCall(Box::new(ParkedCall::parse(message)?)),
            "ParkedCallTimeOut" => Self::ParkedCallTimeOut(Box::new(ParkedCall::parse(message)?)),
            "ParkedCallGiveUp" => Self::ParkedCallGiveUp(Box::new(ParkedCall::parse(message)?)),
            "ParkedCallSwap" => Self::ParkedCallSwap(Box::new(ParkedCall::parse(message)?)),
            "Parkinglot" => Self::Parkinglot(Parkinglot::parse(message)?),
            "Registry" => Self::Registry(Registry::parse(message)),
            "OutboundRegistrationDetail" => {
                Self::OutboundRegistrationDetail(OutboundRegistrationDetail::parse(message)?)
            }
            "UserEvent" => Self::UserEvent(UserEvent::parse(message)?),
            "NewCallerid" => Self::NewCallerid(NewCallerid::parse(message)?),
            "MusicOnHoldStop" => Self::MusicOnHoldStop(ChannelEvent::parse(message)?),
            "ChannelTalkingStart" => Self::ChannelTalkingStart(ChannelEvent::parse(message)?),
            "QueueMember" => Self::QueueMember(QueueMember::parse_listed(message)?),
            "SoftHangupRequest" => Self::SoftHangupRequest(HangupRequest::parse(message)?),
            "DTMFBegin" => Self::DTMFBegin(Dtmf::parse(message)?),
            "DTMFEnd" => Self::DTMFEnd(Dtmf::parse(message)?),
            "MixMonitorStart" => Self::MixMonitorStart(ChannelEvent::parse(message)?),
            "MixMonitorStop" => Self::MixMonitorStop(ChannelEvent::parse(message)?),
            "ChanSpyStart" => Self::ChanSpyStart(Box::new(ChanSpy::parse(message)?)),
            "ChanSpyStop" => Self::ChanSpyStop(Box::new(ChanSpy::parse(message)?)),
            "Pickup" => Self::Pickup(Box::new(Pickup::parse(message)?)),
            "FullyBooted" => Self::FullyBooted(FullyBooted::parse(message)),
            "Load" => Self::Load(ModuleChange::parse(message)?),
            "Unload" => Self::Unload(ModuleChange::parse(message)?),
            "Shutdown" => Self::Shutdown(Shutdown::parse(message)),
            _ => return None,
        };
        Some(event)
    }
}

impl Channel {
    fn parse(message: &AmiMessage, prefix: &str) -> Option<Self> {
        let get = |name| message.get_prefixed(prefix, name);
        let text = |name| get(name).and_then(known);
        let variable = |variable: &str| {
            let (name, value) = variable.split_once('=')?;
            Some((name.to_string(), unescape(value)))
        };
        let name = |name| text(name).map(|value| unescape(&value));
        Some(Self {
            name: text("Channel")?,
            uniqueid: text("Uniqueid")?,
            linkedid: text("Linkedid"),
            state: get("ChannelState").and_then(|value| value.parse().ok()),
            state_description: text("ChannelStateDesc"),
            caller_id_number: text("CallerIDNum"),
            caller_id_name: name("CallerIDName"),
            connected_line_number: text("ConnectedLineNum"),
            connected_line_name: name("ConnectedLineName"),
            language: text("Language"),
            account_code: text("AccountCode"),
            context: text("Context"),
            extension: text("Exten"),
            priority: get("Priority").and_then(|value| value.parse().ok()),
            tenant_id: text("Tenantid"),
            variables: message
                .get_all_prefixed(prefix, "ChanVariable")
                .filter_map(variable)
                .collect(),
        })
    }
}

impl Bridge {
    fn parse(message: &AmiMessage, prefix: &str) -> Option<Self> {
        let get = |name| message.get_prefixed(prefix, name);
        let text = |name| get(name).and_then(known);
        Some(Self {
            uniqueid: text("BridgeUniqueid")?,
            bridge_type: text("BridgeType"),
            technology: text("BridgeTechnology"),
            creator: text("BridgeCreator"),
            name: text("BridgeName"),
            channel_count: get("BridgeNumChannels").and_then(|value| value.parse().ok()),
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
            // The server says `unknown` if there is none.
            dial_string: text(message, "DialString").filter(|value| value != "unknown"),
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

impl AgentCall {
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
        Self::parse_with(message, "Interface", "MemberName")
    }

    /// In the answer of `QueueStatus`, which has two other headers.
    fn parse_listed(message: &AmiMessage) -> Option<Self> {
        Self::parse_with(message, "Location", "Name")
    }

    fn parse_with(message: &AmiMessage, interface: &str, member_name: &str) -> Option<Self> {
        let time = |name| unix_time(message, name);
        let flag = |name| match message.get(name)? {
            "0" => Some(false),
            "1" => Some(true),
            _ => None,
        };
        Some(Self {
            queue: text(message, "Queue")?,
            interface: text(message, interface)?,
            member_name: text(message, member_name),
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
            wrapup_time: seconds(message, "Wrapuptime"),
        })
    }
}

/// The value of a header, unless it is empty or the server does not know it.
fn text(message: &AmiMessage, name: &str) -> Option<String> {
    message.get(name).and_then(known)
}

fn known(value: &str) -> Option<String> {
    let known = !value.is_empty() && value != "<unknown>";
    known.then(|| value.to_string())
}

/// Undoes `ast_escape_c`, which the server uses only in some values.
fn unescape(value: &str) -> String {
    let mut text = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            text.push(c);
            continue;
        }
        match chars.next() {
            Some('a') => text.push('\x07'),
            Some('b') => text.push('\x08'),
            Some('f') => text.push('\x0c'),
            Some('n') => text.push('\n'),
            Some('r') => text.push('\r'),
            Some('t') => text.push('\t'),
            Some('v') => text.push('\x0b'),
            Some(c @ ('\\' | '\'' | '"' | '?')) => text.push(c),
            other => {
                text.push('\\');
                text.extend(other);
            }
        }
    }
    text
}

fn number<T: FromStr>(message: &AmiMessage, name: &str) -> Option<T> {
    message.get(name)?.parse().ok()
}

/// Reads three numbers, such as `01:02:03`.
fn three_numbers<T: FromStr>(text: &str, separator: char) -> Option<[T; 3]> {
    let mut parts = text.split(separator).map(|part| {
        let is_number = part.bytes().all(|byte| byte.is_ascii_digit());
        part.parse().ok().filter(|_| is_number)
    });
    let numbers = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(numbers)
}

fn seconds(message: &AmiMessage, name: &str) -> Option<Duration> {
    number(message, name).map(Duration::from_secs)
}

fn milliseconds(message: &AmiMessage, name: &str) -> Option<Duration> {
    number(message, name).map(Duration::from_millis)
}

/// The server sends 0 for what never happened.
fn unix_time(message: &AmiMessage, name: &str) -> Option<SystemTime> {
    let since_epoch = seconds(message, name).filter(|time| !time.is_zero())?;
    SystemTime::UNIX_EPOCH.checked_add(since_epoch)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn event(text: &str) -> Event {
        Event::from(&AmiMessage::parse(&text.replace('\n', "\r\n")))
    }

    /// The headers of a channel, as the server sends them.
    pub(super) fn channel(prefix: &str, id: &str) -> String {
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
            "Tenantid: acme",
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
            tenant_id: some("acme"),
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
    fn test_names_and_variables_have_the_original_text() {
        // As a real server sends them.
        let text = r#"Event: Newchannel
Channel: PJSIP/1
Uniqueid: 1
CallerIDName: O\'Brien\? \"x\"
ConnectedLineName: a\\nb\tc\z\
Exten: a\'b
ChanVariable: FOO={\"a\":\"b\\c\"}

"#;
        let Event::Newchannel(event) = event(text) else {
            panic!("no type");
        };
        let channel = event.channel;
        assert_eq!(channel.caller_id_name.as_deref(), Some(r#"O'Brien? "x""#));
        // What is not an escape stays.
        let name = channel.connected_line_name;
        assert_eq!(name.as_deref(), Some("a\\nb\tc\\z\\"));
        assert_eq!(channel.extension.as_deref(), Some(r"a\'b"));
        let variable = ("FOO".to_string(), r#"{"a":"b\c"}"#.to_string());
        assert_eq!(channel.variables, [variable]);
    }

    #[test]
    fn test_call_events_have_their_headers() {
        let (caller, agent) = (channel("", "1"), channel("Dest", "2"));
        let text = format!("Event: DialEnd\n{caller}{agent}Forward: Local/3\nDialStatus: BUSY\n\n");
        let Event::DialEnd(dial) = event(&text) else {
            panic!("no type");
        };
        assert_eq!(dial.caller.unwrap().uniqueid, "1");
        assert_eq!(dial.destination.uniqueid, "2");
        assert_eq!(dial.forward.as_deref(), Some("Local/3"));
        assert_eq!(dial.status.as_deref(), Some("BUSY"));

        for (header, expected) in [("100", Some("100")), ("unknown", None)] {
            let text = format!("Event: DialBegin\n{agent}DialString: {header}\n\n");
            let Event::DialBegin(dial) = event(&text) else {
                panic!("no type");
            };
            assert_eq!((dial.dial_string.as_deref(), dial.caller), (expected, None));
        }

        let text = format!("Event: Hangup\n{caller}Cause: 17\nCause-txt: User busy\n\n");
        let Event::Hangup(hangup) = event(&text) else {
            panic!("no type");
        };
        assert_eq!(hangup.cause, Some(17));
        assert_eq!(hangup.cause_description.as_deref(), Some("User busy"));

        for (header, success) in [("Success", true), ("Failure", false)] {
            let text = format!(
                "Event: OriginateResponse\nActionID: 7\nResponse: {header}\n\
                 Channel: PJSIP/1\nReason: 5\nUniqueid: <unknown>\n\n"
            );
            let Event::OriginateResponse(response) = event(&text) else {
                panic!("no type");
            };
            assert_eq!(response.success, success);
            assert_eq!(response.action_id.as_deref(), Some("7"));
            assert_eq!((response.reason, response.uniqueid), (Some(5), None));
        }

        let bridge = "BridgeUniqueid: b\nBridgeType: basic\nBridgeTechnology: simple_bridge\n\
                      BridgeCreator: c\nBridgeName: n\nBridgeNumChannels: 2\n";
        let text = format!("Event: BridgeEnter\n{bridge}{caller}SwapUniqueid: 9\n\n");
        let Event::BridgeEnter(entered) = event(&text) else {
            panic!("no type");
        };
        assert_eq!(entered.swap_uniqueid.as_deref(), Some("9"));
        let bridge = entered.bridge;
        let texts = [
            bridge.bridge_type,
            bridge.technology,
            bridge.creator,
            bridge.name,
        ];
        let expected = ["basic", "simple_bridge", "c", "n"].map(|text| Some(text.to_string()));
        assert_eq!(texts, expected);
    }

    #[test]
    fn test_queue_events_have_their_headers() {
        let (caller, agent) = (channel("", "1"), channel("Dest", "2"));
        let queue = "Queue: sales\nPosition: 1\nOriginalPosition: 3\nCount: 4\nHoldTime: 5\n";
        let Event::QueueCallerAbandon(event) =
            super::tests::event(&format!("Event: QueueCallerAbandon\n{caller}{queue}\n"))
        else {
            panic!("no type");
        };
        assert_eq!(
            (event.position, event.original_position),
            (Some(1), Some(3))
        );
        assert_eq!(event.hold_time, Some(Duration::from_secs(5)));
        let Event::QueueCallerJoin(event) =
            super::tests::event(&format!("Event: QueueCallerJoin\n{caller}{queue}\n"))
        else {
            panic!("no type");
        };
        assert_eq!((event.position, event.count), (Some(1), Some(4)));

        for name in ["AgentCalled", "AgentDump"] {
            let member = "Queue: sales\nInterface: PJSIP/2\nMemberName: Ana\n";
            let text = format!("Event: {name}\n{caller}{agent}{member}\n");
            let (Event::AgentCalled(event) | Event::AgentDump(event)) = super::tests::event(&text)
            else {
                panic!("no type");
            };
            assert_eq!(event.caller.unwrap().uniqueid, "1");
            assert_eq!(event.agent.unwrap().uniqueid, "2");
            assert_eq!(event.member_name.as_deref(), Some("Ana"));
        }

        let member = "Queue: sales\nInterface: PJSIP/2\nMemberName: O'Brien \\b\n\
                      StateInterface: PJSIP/3\nMembership: static\nCallsTaken: 6\n\
                      LoginTime: 7\nLastPause: 8\nLastCall: 9\nPausedReason: don't\n\n";
        let Event::QueueMemberAdded(event) =
            super::tests::event(&format!("Event: QueueMemberAdded\n{member}"))
        else {
            panic!("no type");
        };
        let time = |seconds| Some(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds));
        assert_eq!(event.login_time, time(7));
        assert_eq!((event.last_pause, event.last_call), (time(8), time(9)));
        assert_eq!(event.calls_taken, Some(6));
        assert_eq!(event.state_interface.as_deref(), Some("PJSIP/3"));
        assert_eq!(event.membership.as_deref(), Some("static"));
        // The server does not escape these.
        assert_eq!(event.member_name.as_deref(), Some("O'Brien \\b"));
        assert_eq!(event.paused_reason.as_deref(), Some("don't"));
    }

    #[test]
    fn test_each_event_has_the_variant_with_its_name() {
        let text = format!(
            "{}{}{}{}{}{}Newname: c\nVariable: d\nAgent: 1\nPeer: e\nAOR: f\nDevice: g\n\
             UserEvent: h\nModule: j\nObjectName: k\nUri: l\nLocation: i\nQueue: a\nInterface: b\nBridgeUniqueid: c\nToBridgeUniqueid: d\n\
             FromBridgeUniqueid: e\nResponse: Success\nEventName: m\nConference: n\nName: o\n\n",
            channel("", "1"),
            channel("Dest", "2"),
            channel("Transferer", "3"),
            channel("OrigTransferer", "4"),
            channel("SecondTransferer", "5"),
            channel("Transferee", "6") + &channel("Spyer", "7") + &channel("Parkee", "8"),
        );
        let names = "Newchannel Newstate NewConnectedLine Hangup Hold Unhold DialBegin DialState \
             DialEnd OriginateResponse BridgeCreate BridgeDestroy BridgeMerge BridgeEnter \
             BridgeLeave BlindTransfer AttendedTransfer QueueCallerJoin QueueCallerLeave \
             QueueCallerAbandon AgentCalled AgentConnect AgentComplete AgentRingNoAnswer AgentDump \
             QueueMemberAdded QueueMemberRemoved QueueMemberPause QueueMemberPenalty \
             QueueMemberRinginuse QueueMemberStatus QueueParams QueueMember QueueEntry QueueSummary \
             AgentLogin AgentLogoff Newexten NewCallerid NewAccountCode HangupRequest \
             SoftHangupRequest Rename VarSet DTMFBegin DTMFEnd MusicOnHoldStart MusicOnHoldStop \
             ChannelTalkingStart ChannelTalkingStop Pickup CoreShowChannel PeerStatus ContactStatus \
             DeviceStateChange ExtensionStatus ListDialplan FullyBooted Shutdown Load Unload UserEvent \
             MixMonitorStart MixMonitorStop ChanSpyStart ChanSpyStop EndpointList ContactList Cdr CEL \
             ConfbridgeStart ConfbridgeEnd ConfbridgeJoin ConfbridgeLeave ConfbridgeMute \
             ConfbridgeUnmute ConfbridgeTalking ConfbridgeRecord ConfbridgeStopRecord \
             ConfbridgeList ConfbridgeListRooms ParkedCall UnParkedCall ParkedCallTimeOut \
             ParkedCallGiveUp ParkedCallSwap Parkinglot Registry OutboundRegistrationDetail";
        for name in names.split_whitespace() {
            let debug = format!("{:?}", event(&format!("Event: {name}\n{text}")));
            assert_eq!(debug.split('(').next(), Some(name));
        }
    }

    #[test]
    fn test_event_has_the_size_of_one_channel() {
        let size = std::mem::size_of::<Event>();
        assert!(size <= 2 * std::mem::size_of::<Channel>(), "{size}");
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
            "Event: LocalBridge\nLocalOptimization: No\n\n",
            "Event: Hangup\nChannel: PJSIP/1\n\n",
            "Event: AgentConnect\nQueue: sales\n\n",
            "Event: OriginateResponse\nResponse: Success\n\n",
        ] {
            assert_eq!(event(text), Event::Other, "{text}");
        }
    }
}
