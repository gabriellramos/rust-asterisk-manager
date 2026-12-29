//! The registrations of the trunks in their providers.

use super::{seconds, text};
use crate::AmiMessage;
use std::time::Duration;

/// See [`Event::Registry`](super::Event::Registry).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Registry {
    /// `PJSIP`, `IAX2`, or `SIP` for the old `chan_sip`.
    pub channel_type: Option<String>,
    /// The user. For `PJSIP`, it is the `client_uri` of the registration, such as
    /// `sip:me@provider.example`.
    pub username: Option<String>,
    /// The server. For `PJSIP`, it is the `server_uri` of the registration, such as
    /// `sip:provider.example`.
    pub domain: Option<String>,
    /// For `PJSIP`, `Registered`, `Unregistered`, or `Rejected`, also if the provider did not
    /// answer.
    pub status: Option<String>,
    /// Why, only for `IAX2`.
    pub cause: Option<String>,
}

/// A registration of `pjsip.conf` in another server, in the answer of the
/// `PJSIPShowRegistrationsOutbound` action.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct OutboundRegistrationDetail {
    /// The name of the registration.
    pub name: String,
    /// `Registered`, `Unregistered`, or `Rejected`, also if the provider did not answer. `None`
    /// after [`PJSIPUnregister::every_registration`](crate::actions::PJSIPUnregister::every_registration).
    pub status: Option<String>,
    /// Who registers, such as `sip:me@provider.example`.
    pub client_uri: Option<String>,
    /// Where, such as `sip:provider.example`.
    pub server_uri: Option<String>,
    /// The endpoint of the calls that come in by it, if the registration uses `line`.
    pub endpoint: Option<String>,
    /// The user in the address where the provider sends the calls.
    pub contact_user: Option<String>,
    /// The name of the transport.
    pub transport: Option<String>,
    /// For how long it asks to be registered.
    pub expiration: Option<Duration>,
}

impl OutboundRegistrationDetail {
    /// Whether an event is about this registration. The event does not have its name, only its
    /// addresses, so it is of every registration with the same ones.
    pub fn is_of(&self, event: &Registry) -> bool {
        event.has_addresses(&self.client_uri, &self.server_uri)
    }

    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        Some(Self {
            name: text(message, "ObjectName")?,
            status: text(message, "Status"),
            client_uri: text(message, "ClientUri"),
            server_uri: text(message, "ServerUri"),
            endpoint: text(message, "Endpoint"),
            contact_user: text(message, "ContactUser"),
            transport: text(message, "Transport"),
            expiration: seconds(message, "Expiration"),
            // The server also sends `NextReg`, but it was 0 in every test, also when registered.
        })
    }
}

impl Registry {
    pub(crate) fn has_addresses(&self, client: &Option<String>, server: &Option<String>) -> bool {
        self.channel_type.as_deref() == Some("PJSIP")
            && self.username == *client
            && self.domain == *server
    }

    pub(super) fn parse(message: &AmiMessage) -> Self {
        Self {
            channel_type: text(message, "ChannelType"),
            username: text(message, "Username"),
            domain: text(message, "Domain"),
            status: text(message, "Status"),
            cause: text(message, "Cause"),
        }
    }
}
