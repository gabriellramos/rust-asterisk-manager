//! Devices, the server, and the events of applications.

use super::{number, text, Channel};
use crate::AmiMessage;
use std::time::Duration;

/// See [`Event::PeerStatus`](super::Event::PeerStatus).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PeerStatus {
    /// Such as `PJSIP/100`.
    pub peer: String,
    /// Such as `PJSIP`.
    pub channel_type: Option<String>,
    /// Such as `Registered`, `Unregistered`, `Reachable` or `Unreachable`.
    pub status: Option<String>,
    /// Why the status changed.
    pub cause: Option<String>,
    /// The address of the device.
    pub address: Option<String>,
}

/// See [`Event::ContactStatus`](super::Event::ContactStatus).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ContactStatus {
    /// The address of record that the contact belongs to.
    pub aor: String,
    /// Where the device is, such as `sip:100@10.0.0.1:5060`.
    pub uri: Option<String>,
    /// Such as `Created`, `Removed`, `Reachable` or `Unreachable`.
    pub status: Option<String>,
    /// The PJSIP endpoint.
    pub endpoint: Option<String>,
    /// How long the device took to answer, if the server measured it.
    pub round_trip: Option<Duration>,
}

/// See [`Event::DeviceStateChange`](super::Event::DeviceStateChange).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DeviceStateChange {
    /// Such as `PJSIP/100` or `Queue:sales`.
    pub device: String,
    /// Such as `NOT_INUSE`, `INUSE`, `RINGING` or `UNAVAILABLE`.
    pub state: Option<String>,
}

/// See [`Event::ExtensionStatus`](super::Event::ExtensionStatus).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ExtensionStatus {
    /// The extension.
    pub extension: String,
    /// The context of the extension.
    pub context: Option<String>,
    /// The devices that it depends on, such as `PJSIP/100`.
    pub hint: Option<String>,
    /// The number of the state: 0 is idle, 1 is in use, 8 is ringing. It is
    /// negative if the extension or its hint was removed.
    pub status: Option<i32>,
    /// Such as `Idle`, `InUse` or `Ringing`.
    pub status_description: Option<String>,
}

/// A line of the dialplan, in the answer of the `ShowDialPlan` action. It is a step of an
/// extension, or something else that the context has.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ListDialplan {
    /// The name of the context.
    pub context: String,
    /// The extension or its pattern, such as `_1XX`, if this is a step.
    pub extension: Option<String>,
    /// The number of the step, or `hint`.
    pub priority: Option<String>,
    /// The label of the step.
    pub label: Option<String>,
    /// The application, or the devices of a hint.
    pub application: Option<String>,
    /// The arguments of the application.
    pub application_data: Option<String>,
    /// Another context that this one includes.
    pub included_context: Option<String>,
    /// What loaded it, such as `pbx_config`.
    pub registrar: Option<String>,
}

/// See [`Event::FullyBooted`](super::Event::FullyBooted).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FullyBooted {
    /// How long the server has been running. A short one means that it restarted.
    pub uptime: Option<Duration>,
    /// How long ago its configuration was loaded.
    pub last_reload: Option<Duration>,
}

/// See [`Event::Load`](super::Event::Load).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ModuleChange {
    /// The name as it was asked for, such as `app_queue.so`, or `app_queue` if someone
    /// unloaded it like that in the command line.
    pub module: String,
    /// `Success`, or another word such as `Decline` or `Failure`. Some failures do not have
    /// an event, such as a file that does not exist.
    pub status: Option<String>,
}

impl ModuleChange {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        Some(Self {
            module: text(message, "Module")?,
            status: text(message, "Status"),
        })
    }
}

/// See [`Event::Shutdown`](super::Event::Shutdown).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Shutdown {
    /// `Cleanly`, or `Uncleanly` if there were calls.
    pub shutdown: Option<String>,
    /// Whether the server will start again.
    pub restart: Option<bool>,
}

/// An event of an application or of the dialplan. Its own headers are in the
/// [`AmiMessage`](crate::AmiMessage).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct UserEvent {
    /// The name that who sent it chose.
    pub name: String,
    /// The channel, if the dialplan sent it.
    pub channel: Option<Channel>,
}

impl PeerStatus {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        Some(Self {
            peer: text(message, "Peer")?,
            channel_type: text(message, "ChannelType"),
            status: text(message, "PeerStatus"),
            cause: text(message, "Cause"),
            address: text(message, "Address"),
        })
    }
}

impl ContactStatus {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        Some(Self {
            aor: text(message, "AOR")?,
            uri: text(message, "URI"),
            status: text(message, "ContactStatus"),
            endpoint: text(message, "EndpointName"),
            // The server sends 0 if it did not measure.
            round_trip: number(message, "RoundtripUsec")
                .filter(|time| *time > 0)
                .map(Duration::from_micros),
        })
    }
}

impl DeviceStateChange {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        Some(Self {
            device: text(message, "Device")?,
            state: text(message, "State"),
        })
    }
}

impl ExtensionStatus {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        Some(Self {
            extension: text(message, "Exten")?,
            context: text(message, "Context"),
            hint: text(message, "Hint"),
            status: number(message, "Status"),
            status_description: text(message, "StatusText"),
        })
    }
}

impl ListDialplan {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        Some(Self {
            context: text(message, "Context")?,
            extension: text(message, "Extension"),
            priority: text(message, "Priority"),
            label: text(message, "ExtensionLabel"),
            application: text(message, "Application"),
            application_data: text(message, "AppData"),
            included_context: text(message, "IncludeContext"),
            registrar: text(message, "Registrar"),
        })
    }
}

impl FullyBooted {
    pub(super) fn parse(message: &AmiMessage) -> Self {
        let seconds = |name| number(message, name).map(Duration::from_secs);
        Self {
            uptime: seconds("Uptime"),
            last_reload: seconds("LastReload"),
        }
    }
}

impl Shutdown {
    pub(super) fn parse(message: &AmiMessage) -> Self {
        let restart = match message.get("Restart") {
            Some("True") => Some(true),
            Some("False") => Some(false),
            _ => None,
        };
        Self {
            shutdown: text(message, "Shutdown"),
            restart,
        }
    }
}

impl UserEvent {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        Some(Self {
            name: text(message, "UserEvent")?,
            channel: Channel::parse(message, ""),
        })
    }
}
