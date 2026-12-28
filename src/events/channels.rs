//! More events of the channels.

use super::{milliseconds, number, text, unescape, Channel};
use crate::AmiMessage;
use std::time::Duration;

/// A step of the dialplan. See [`Event::Newexten`](super::Event::Newexten).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Newexten {
    /// The channel, with its context, extension and priority.
    pub channel: Channel,
    /// The application that starts, such as `Dial`.
    pub application: Option<String>,
    /// The arguments of the application.
    pub application_data: Option<String>,
}

/// See [`Event::NewCallerid`](super::Event::NewCallerid).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct NewCallerid {
    /// The channel, with the new number and name.
    pub channel: Channel,
    /// Whether the caller allows to show them: a number and its description, such as
    /// `0 (Presentation Allowed, Not Screened)`.
    pub presentation: Option<String>,
}

impl NewCallerid {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        Some(Self {
            channel: Channel::parse(message, "")?,
            presentation: text(message, "CID-CallingPres"),
        })
    }
}

/// See [`Event::NewAccountCode`](super::Event::NewAccountCode).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct NewAccountCode {
    /// The channel, with the new account code.
    pub channel: Channel,
    /// The previous one.
    pub old_account_code: Option<String>,
}

/// Something asked a channel to end. The [`Hangup`](super::Event::Hangup) comes later.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct HangupRequest {
    /// The channel that will end.
    pub channel: Channel,
    /// The Q.850 cause, if the request has one. A `SoftHangupRequest` never has it: the
    /// server sends an internal flag there.
    pub cause: Option<u32>,
}

/// See [`Event::ChanSpyStart`](super::Event::ChanSpyStart).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChanSpy {
    /// The channel of the supervisor.
    pub spyer: Channel,
    /// The channel that is spied. A `ChanSpyStop` can come without it.
    pub spyee: Option<Channel>,
}

impl ChanSpy {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        Some(Self {
            spyer: Channel::parse(message, "Spyer")?,
            spyee: Channel::parse(message, "Spyee"),
        })
    }
}

/// See [`Event::Rename`](super::Event::Rename).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Rename {
    /// The ID of the channel, which does not change.
    pub uniqueid: String,
    /// The previous name.
    pub old_name: String,
    /// The name from now on.
    pub new_name: String,
}

/// See [`Event::VarSet`](super::Event::VarSet).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct VarSet {
    /// `None` for a global variable.
    pub channel: Option<Channel>,
    /// The name of the variable, or a function such as `CDR(userfield)`.
    pub name: String,
    /// The new value, which can be empty.
    pub value: String,
}

/// A key pressed during a call.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Dtmf {
    /// The channel that received or sent the key.
    pub channel: Channel,
    /// `0` to `9`, `*`, `#`, or `A` to `D`.
    pub digit: Option<String>,
    /// `Received` from the device, or `Sent` to it.
    pub direction: Option<String>,
    /// How long it was pressed. Only in `DTMFEnd`.
    pub duration: Option<Duration>,
}

/// See [`Event::MusicOnHoldStart`](super::Event::MusicOnHoldStart).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct MusicOnHoldStart {
    /// The channel that listens.
    pub channel: Channel,
    /// The class of the music, from `musiconhold.conf`.
    pub class: Option<String>,
}

/// See [`Event::ChannelTalkingStop`](super::Event::ChannelTalkingStop).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChannelTalkingStop {
    /// The channel that was talking.
    pub channel: Channel,
    /// How long it talked.
    pub duration: Option<Duration>,
}

/// See [`Event::Pickup`](super::Event::Pickup).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Pickup {
    /// Who answers the call of another one.
    pub channel: Channel,
    /// The channel that was ringing.
    pub target: Option<Channel>,
}

/// A channel in the answer of the `CoreShowChannels` action.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CoreShowChannel {
    /// The channel, as it is now.
    pub channel: Channel,
    /// The application that it runs, such as `Queue`.
    pub application: Option<String>,
    /// The arguments of the application.
    pub application_data: Option<String>,
    /// How long the channel has existed.
    pub duration: Option<Duration>,
    /// The bridge that it is in.
    pub bridge_uniqueid: Option<String>,
}

impl Newexten {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        Some(Self {
            channel: Channel::parse(message, "")?,
            application: text(message, "Application"),
            application_data: text(message, "AppData"),
        })
    }
}

impl NewAccountCode {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        Some(Self {
            channel: Channel::parse(message, "")?,
            old_account_code: text(message, "OldAccountCode"),
        })
    }
}

impl HangupRequest {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        Some(Self {
            channel: Channel::parse(message, "")?,
            cause: number(message, "Cause").filter(|_| message.name() == "HangupRequest"),
        })
    }
}

impl Rename {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        Some(Self {
            uniqueid: text(message, "Uniqueid")?,
            old_name: text(message, "Channel")?,
            new_name: text(message, "Newname")?,
        })
    }
}

impl VarSet {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        // The server says `none` for a global variable.
        let is_global = message.get("Uniqueid") == Some("none");
        let channel = Channel::parse(message, "").filter(|_| !is_global);
        Some(Self {
            channel,
            name: text(message, "Variable")?,
            value: unescape(message.get("Value").unwrap_or_default()),
        })
    }
}

impl Dtmf {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        Some(Self {
            channel: Channel::parse(message, "")?,
            digit: text(message, "Digit"),
            direction: text(message, "Direction"),
            duration: milliseconds(message, "DurationMs"),
        })
    }
}

impl MusicOnHoldStart {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        Some(Self {
            channel: Channel::parse(message, "")?,
            class: text(message, "Class"),
        })
    }
}

impl ChannelTalkingStop {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        Some(Self {
            channel: Channel::parse(message, "")?,
            duration: milliseconds(message, "Duration"),
        })
    }
}

impl Pickup {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        Some(Self {
            channel: Channel::parse(message, "")?,
            target: Channel::parse(message, "Target"),
        })
    }
}

impl CoreShowChannel {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        Some(Self {
            channel: Channel::parse(message, "")?,
            application: text(message, "Application"),
            application_data: text(message, "ApplicationData"),
            duration: message.get("Duration").and_then(clock_time),
            bridge_uniqueid: text(message, "BridgeId"),
        })
    }
}

/// Reads hours, minutes and seconds, such as `01:02:03`.
fn clock_time(text: &str) -> Option<Duration> {
    let mut parts = text.split(':').map(|part| part.parse::<u64>().ok());
    let (hours, minutes, seconds) = (parts.next()??, parts.next()??, parts.next()??);
    if parts.next().is_some() {
        return None;
    }
    let minutes = hours.checked_mul(60)?.checked_add(minutes)?;
    let seconds = minutes.checked_mul(60)?.checked_add(seconds)?;
    Some(Duration::from_secs(seconds))
}
