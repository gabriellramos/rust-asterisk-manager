//! Devices, the server, and the events of applications.

use super::{number, seconds, text, unix_time, Channel};
use crate::AmiMessage;
use std::time::{Duration, SystemTime};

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
    /// The number of the state, which is several flags together. See
    /// [`is_ringing`](Self::is_ringing) and the other methods.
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

/// The server sends 0 or `N/A` if it did not measure.
fn round_trip(message: &AmiMessage) -> Option<Duration> {
    let time = number(message, "RoundtripUsec").filter(|time| *time > 0);
    time.map(Duration::from_micros)
}

/// See [`Event::EndpointList`](super::Event::EndpointList).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct EndpointList {
    /// Its name, such as `100` for the channels `PJSIP/100-...`.
    pub endpoint: String,
    /// The names of its AORs, where its contacts register.
    pub aors: Vec<String>,
    /// Where it can be called: the AOR, a `/` and the address. It is empty if nobody is
    /// registered.
    pub contacts: Vec<String>,
    /// Such as `Not in use`, `In use`, `Ringing` or `Unavailable`. These are not the words of
    /// [`DeviceStateChange`].
    pub device_state: Option<String>,
    /// How many channels it has now.
    pub active_channels: Option<u32>,
}

impl EndpointList {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        let list = |name| {
            // There is a `Contacts` for each AOR.
            let names = message.get_all(name).flat_map(|names| names.split(','));
            let names = names.map(str::trim).filter(|name| !name.is_empty());
            names.map(String::from).collect()
        };
        Some(Self {
            endpoint: text(message, "ObjectName")?,
            aors: list("Aor"),
            contacts: list("Contacts"),
            device_state: text(message, "DeviceState"),
            active_channels: number(message, "ActiveChannels"),
        })
    }
}

/// See [`Event::ContactList`](super::Event::ContactList).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ContactList {
    /// The address, such as `sip:100@10.0.0.5:5060`.
    pub uri: String,
    /// The endpoint that registered it.
    pub endpoint: Option<String>,
    /// The name and the version of the phone.
    pub user_agent: Option<String>,
    /// `Reachable`, `Unreachable`, `NonQualified` if the server does not check, or
    /// `Unknown`. The same words as in [`ContactStatus`].
    pub status: Option<String>,
    /// How long the device took to answer, if the server measured it.
    pub round_trip: Option<Duration>,
    /// When the registration ends, if it is not renewed.
    pub expiration: Option<SystemTime>,
    /// The IP address in the `Via` header of the registration.
    pub via_address: Option<String>,
}

impl ContactList {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        Some(Self {
            uri: text(message, "Uri")?,
            endpoint: text(message, "Endpoint"),
            user_agent: text(message, "UserAgent"),
            status: text(message, "Status"),
            round_trip: round_trip(message),
            expiration: unix_time(message, "ExpirationTime"),
            via_address: text(message, "ViaAddr"),
        })
    }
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
    pub status: Option<String>,
    /// Whether the server will start again.
    pub restart: Option<bool>,
}

/// An event of an application, with [`actions::UserEvent`](crate::actions::UserEvent), or of
/// the dialplan, such as `UserEvent(Ticket,Number: 7)`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct UserEvent {
    /// The name that who sent it chose.
    pub name: String,
    /// The channel, if the dialplan sent it.
    pub channel: Option<Channel>,
    /// The names and the values that who sent it chose, in order. `ActionID` is not here.
    ///
    /// From the dialplan, the server leaves out what has no `:`, and keeps only the last value
    /// of a repeated name.
    pub fields: Vec<(String, String)>,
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
            round_trip: round_trip(message),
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
        let seconds = |name| seconds(message, name);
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
            status: text(message, "Shutdown"),
            restart,
        }
    }
}

/// All of them are `false` without a [`status`](Self::status).
impl ExtensionStatus {
    /// Nobody uses it, and it can be called.
    pub fn is_idle(&self) -> bool {
        self.status == Some(0)
    }

    /// It is in a call. It can be [`is_ringing`](Self::is_ringing) too.
    pub fn is_in_use(&self) -> bool {
        self.has_flag(1)
    }

    /// Every device is busy.
    pub fn is_busy(&self) -> bool {
        self.has_flag(2)
    }

    /// No device is available, for example because none is registered.
    pub fn is_unavailable(&self) -> bool {
        self.has_flag(4)
    }

    /// It rings.
    pub fn is_ringing(&self) -> bool {
        self.has_flag(8)
    }

    /// Its call is on hold.
    pub fn is_on_hold(&self) -> bool {
        self.has_flag(16)
    }

    /// The extension or its hint does not exist anymore.
    pub fn is_removed(&self) -> bool {
        self.status.is_some_and(|status| status < 0)
    }

    fn has_flag(&self, flag: i32) -> bool {
        // The negative ones are not flags.
        self.status
            .is_some_and(|status| status > 0 && status & flag != 0)
    }
}

impl UserEvent {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        Some(Self {
            name: text(message, "UserEvent")?,
            channel: Channel::parse(&message.until("UserEvent"), ""),
            fields: message
                .after("UserEvent")
                // The dialplan can have a space after each comma.
                .map(|(name, value)| (name.trim().to_string(), value.to_string()))
                // The server sends back the one of the action too.
                .filter(|(name, _)| !name.eq_ignore_ascii_case("ActionID"))
                .collect(),
        })
    }

    /// The value of a field, or the last one if it is repeated, as in
    /// [`AmiMessage::get`](crate::AmiMessage::get). The name is not case-sensitive.
    pub fn field(&self, name: &str) -> Option<&str> {
        let mut fields = self.fields.iter().rev();
        let found = fields.find(|(field, _)| field.eq_ignore_ascii_case(name));
        found.map(|(_, value)| value.as_str())
    }
}
