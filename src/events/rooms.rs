//! The conferences of ConfBridge, and the parked calls.

use super::{number, seconds, text, Bridge, Channel};
use crate::AmiMessage;
use std::time::Duration;

/// Something happened to a whole conference. See
/// [`Event::ConfbridgeStart`](super::Event::ConfbridgeStart).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ConfbridgeEvent {
    /// The name of the conference.
    pub conference: String,
    /// The bridge of the conference.
    pub bridge: Option<Bridge>,
}

/// Something happened to a user of a conference. See
/// [`Event::ConfbridgeJoin`](super::Event::ConfbridgeJoin).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ConfbridgeUser {
    /// The name of the conference.
    pub conference: String,
    /// The bridge of the conference.
    pub bridge: Option<Bridge>,
    /// The channel of the user.
    pub channel: Channel,
    /// Whether the user is an administrator.
    pub admin: Option<bool>,
    /// Whether the user is muted. Only in `ConfbridgeJoin`.
    pub muted: Option<bool>,
    /// Whether the user started to talk, or stopped. Only in `ConfbridgeTalking`.
    pub talking: Option<bool>,
}

/// A user of a conference, in the answer of the `ConfbridgeList` action.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ConfbridgeList {
    /// The name of the conference.
    pub conference: String,
    /// The channel of the user.
    pub channel: Channel,
    /// Whether the user is an administrator.
    pub admin: Option<bool>,
    /// Whether the user is a marked one, for whom others can wait.
    pub marked: Option<bool>,
    /// Whether the user waits until a marked one is in the conference.
    pub wait_marked: Option<bool>,
    /// Whether the user leaves with the last marked one.
    pub end_marked: Option<bool>,
    /// Whether the user leaves when any marked one does.
    pub end_marked_any: Option<bool>,
    /// Whether the user is waiting now.
    pub waiting: Option<bool>,
    /// Whether the user is muted.
    pub muted: Option<bool>,
    /// Whether the user is talking. It needs `talk_detection_events` in `confbridge.conf`.
    pub talking: Option<bool>,
    /// How long ago the channel was answered, which can be before it came to the conference.
    pub answered_for: Option<Duration>,
}

/// A conference, in the answer of the `ConfbridgeListRooms` action.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ConfbridgeListRooms {
    /// The name of the conference.
    pub conference: String,
    /// How many users it has, also the ones that wait.
    pub users: Option<u32>,
    /// How many of them are marked.
    pub marked_users: Option<u32>,
    /// Whether nobody else can enter, apart from the administrators.
    pub locked: Option<bool>,
    /// Whether everybody but the administrators is muted.
    pub muted: Option<bool>,
}

impl ConfbridgeEvent {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        Some(Self {
            conference: text(message, "Conference")?,
            bridge: Bridge::parse(message, ""),
        })
    }
}

impl ConfbridgeUser {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        Some(Self {
            conference: text(message, "Conference")?,
            bridge: Bridge::parse(message, ""),
            channel: Channel::parse(message, "")?,
            admin: flag(message, "Admin"),
            muted: flag(message, "Muted"),
            talking: flag(message, "TalkingStatus"),
        })
    }
}

impl ConfbridgeList {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        let flag = |name| flag(message, name);
        Some(Self {
            conference: text(message, "Conference")?,
            channel: Channel::parse(message, "")?,
            admin: flag("Admin"),
            marked: flag("MarkedUser"),
            wait_marked: flag("WaitMarked"),
            end_marked: flag("EndMarked"),
            end_marked_any: flag("EndMarkedAny"),
            waiting: flag("Waiting"),
            muted: flag("Muted"),
            talking: flag("Talking"),
            answered_for: seconds(message, "AnsweredTime"),
        })
    }
}

impl ConfbridgeListRooms {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        Some(Self {
            conference: text(message, "Conference")?,
            users: number(message, "Parties"),
            marked_users: number(message, "Marked"),
            locked: flag(message, "Locked"),
            muted: flag(message, "Muted"),
        })
    }
}

fn flag(message: &AmiMessage, name: &str) -> Option<bool> {
    match message.get(name)? {
        "Yes" | "on" => Some(true),
        "No" | "off" => Some(false),
        _ => None,
    }
}

/// A parked call. See [`Event::ParkedCall`](super::Event::ParkedCall).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ParkedCall {
    /// The channel that is parked.
    pub parkee: Channel,
    /// The channel that takes the call. Only in `UnParkedCall`.
    pub retriever: Option<Channel>,
    /// The device that parked the call, such as `PJSIP/100`. The call can go back to it.
    pub parker_dial_string: Option<String>,
    /// The name of the parking lot.
    pub parking_lot: Option<String>,
    /// The place of the call, which is the extension to dial to take it.
    pub space: Option<u32>,
    /// How long the call can be parked, from the start. `None` if there is no limit.
    pub time_limit: Option<Duration>,
    /// How long it has been parked.
    pub duration: Option<Duration>,
}

/// A parking lot, in the answer of the `Parkinglots` action.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Parkinglot {
    /// The name of the parking lot.
    pub name: String,
    /// The first place.
    pub start_space: Option<u32>,
    /// The last place.
    pub stop_space: Option<u32>,
    /// How long a call can be parked. `None` if there is no limit.
    pub time_limit: Option<Duration>,
}

impl ParkedCall {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        let duration = seconds(message, "ParkingDuration");
        // It is the time that is left. Without a limit, or if the limit is over, it is negative,
        // and the server writes it as an unsigned number, of 32 bits in some servers.
        let left = number::<u64>(message, "ParkingTimeout")
            .map(|left| u32::try_from(left).map_or(left as i64, |left| i64::from(left as i32)));
        let limit = left.zip(duration);
        let limit =
            limit.and_then(|(left, duration)| left.checked_add_unsigned(duration.as_secs()));
        let limit = limit.and_then(|limit| u64::try_from(limit).ok());
        Some(Self {
            parkee: Channel::parse(message, "Parkee")?,
            retriever: Channel::parse(message, "Retriever"),
            parker_dial_string: text(message, "ParkerDialString"),
            parking_lot: text(message, "Parkinglot"),
            space: number(message, "ParkingSpace"),
            time_limit: limit.filter(|limit| *limit > 0).map(Duration::from_secs),
            duration,
        })
    }
}

impl Parkinglot {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        Some(Self {
            name: text(message, "Name")?,
            start_space: number(message, "StartSpace"),
            stop_space: number(message, "StopSpace"),
            time_limit: seconds(message, "Timeout").filter(|limit| !limit.is_zero()),
        })
    }
}
