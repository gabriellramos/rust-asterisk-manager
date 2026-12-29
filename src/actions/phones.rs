//! Actions on the calls of the phones, and to list the phones.

use crate::ActionRequest;
use std::time::Duration;

action! {
    /// Asks for the PJSIP endpoints, with their contacts and their state. Send it with
    /// [`Manager::list`](crate::Manager::list): the answer has
    /// [`EndpointList`](crate::events::Event::EndpointList). The user needs the `system`
    /// class in the `write` option of `manager.conf`.
    ///
    /// Use it after each connection to know who is registered. After that,
    /// [`ContactStatus`](crate::events::Event::ContactStatus) tells what changes.
    PJSIPShowEndpoints
}

impl PJSIPShowEndpoints {
    /// Every endpoint. The server refuses it if there is none.
    pub fn new() -> Self {
        Self::action()
    }
}

/// Whether the server refused [`PJSIPShowEndpoints`] because there is none.
pub(crate) fn is_empty_list(message: &str) -> bool {
    message.starts_with("No endpoints")
}

action! {
    /// Asks for the registered PJSIP contacts, with their addresses. Send it with
    /// [`Manager::list`](crate::Manager::list): the answer has
    /// [`ContactList`](crate::events::Event::ContactList). The user needs the `system`
    /// class in the `write` option of `manager.conf`.
    ///
    /// **If nobody is registered, the server refuses it**, so the result is
    /// [`SendError::Refused`](crate::SendError::Refused) instead of an empty list. The
    /// contacts of the configuration may be missing:
    /// [`PJSIPShowEndpoints`] has them.
    PJSIPShowContacts
}

impl PJSIPShowContacts {
    /// Every contact.
    pub fn new() -> Self {
        Self::action()
    }
}

action! {
    /// Transfers the other side of a call to an extension, as if the phone of this channel
    /// did it. This channel leaves the call. The user needs the `call` class in the `write`
    /// option of `manager.conf`.
    BlindTransfer
}

impl BlindTransfer {
    /// `channel` is the one that transfers, by its name or unique ID. It has to be in a
    /// call. The extension cannot have `@` or `/`.
    pub fn new(channel: impl Into<String>, extension: impl Into<String>) -> Self {
        let extension = extension.into();
        // The server can call it as `Local/extension@context`.
        let is_valid = !extension.contains(['@', '/']);
        let mut transfer = Self::action()
            .with_required("Channel", channel)
            .with_required("Exten", extension);
        if !is_valid {
            transfer.0.refuse("extension has '@' or '/'".to_string());
        }
        transfer
    }

    /// The context of the extension. By default, the one of the channel.
    pub fn context(self, context: impl Into<String>) -> Self {
        self.with_required("Context", context)
    }
}

action! {
    /// Starts an attended transfer: the other side waits, while this channel calls an
    /// extension.
    ///
    /// The transfer ends when this channel hangs up, for example with
    /// [`Hangup`](super::Hangup). To go back to the call, use [`CancelAtxfer`].
    ///
    /// The server does it by sending digits to the channel, so:
    ///
    /// - It needs `atxfer` in the `[featuremap]` of `features.conf`, and the call needs the
    ///   option that lets this side transfer, such as `t` or `T` of `Dial` and `Queue`.
    /// - A success only says that the digits were sent. See
    ///   [`AttendedTransfer`](crate::events::Event::AttendedTransfer) for the result. If the
    ///   call does not let this side transfer, the other side hears them.
    /// - The user needs the `call` class in the `write` option of `manager.conf`.
    Atxfer
}

impl Atxfer {
    /// `channel` is the one that transfers, by its name or unique ID. The extension can only
    /// have digits, `*`, `#` and the letters from A to D.
    pub fn new(channel: impl Into<String>, extension: impl Into<String>) -> Self {
        let extension = extension.into();
        let is_dialed = extension.chars().all(is_digit);
        let mut transfer = Self::action()
            .with_required("Channel", channel)
            .with_required("Exten", extension);
        if !is_dialed {
            transfer.0.refuse("extension cannot be dialed".to_string());
        }
        transfer
    }

    /// The context of the extension. By default, the one of the channel. The server keeps it
    /// for the next transfers of the channel.
    pub fn context(self, context: impl Into<String>) -> Self {
        self.with_required("Context", context)
    }
}

action! {
    /// Cancels an attended transfer, and goes back to the call. A success only says that the
    /// digits of `atxferabort` were sent, also if there is no transfer. The user needs the
    /// `call` class in the `write` option of `manager.conf`.
    CancelAtxfer
}

impl CancelAtxfer {
    /// `channel` is the one that transfers, by its name or unique ID.
    pub fn new(channel: impl Into<String>) -> Self {
        Self::action().with_required("Channel", channel)
    }
}

/// Which audio of a channel [`MuteAudio`] mutes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MutedAudio {
    /// What this channel says: the others do not hear it.
    Said,
    /// What this channel hears: it does not hear the others.
    Heard,
    /// Both.
    Both,
}

action! {
    /// Mutes a channel, or ends it. The server needs the module `res_mutestream`, and the
    /// user the `system` class in the `write` option of `manager.conf`.
    MuteAudio
}

impl MuteAudio {
    /// Mutes the channel with this name or unique ID.
    pub fn mute(channel: impl Into<String>, audio: MutedAudio) -> Self {
        Self::new(channel, audio, "on")
    }

    /// Ends what [`mute`](Self::mute) did with the same `audio`.
    pub fn unmute(channel: impl Into<String>, audio: MutedAudio) -> Self {
        Self::new(channel, audio, "off")
    }

    fn new(channel: impl Into<String>, audio: MutedAudio, state: &str) -> Self {
        let direction = match audio {
            MutedAudio::Said => "in",
            MutedAudio::Heard => "out",
            MutedAudio::Both => "all",
        };
        Self::action()
            .with_required("Channel", channel)
            .with("Direction", direction)
            .with("State", state)
    }
}

action! {
    /// Sends a digit to a channel, such as the option of a menu. The server needs the
    /// module `app_senddtmf`, and the user the `call` class in the `write` option of
    /// `manager.conf`.
    PlayDTMF
}

impl PlayDTMF {
    /// Sends the digit to the phone of the channel with this name or unique ID. It can be a
    /// number, `*`, `#` or a letter from A to D. The server sends no event for it.
    pub fn new(channel: impl Into<String>, digit: char) -> Self {
        let mut play = Self::action()
            .with_required("Channel", channel)
            .with("Digit", digit);
        if !is_digit(digit) {
            play.0.refuse(format!("{digit:?} is not a digit"));
        }
        play
    }

    /// How long it sounds, up to 5 seconds. By default, it is 0.1 seconds, which is also the
    /// shortest one.
    ///
    /// The server does not answer other actions of this connection until it ends, unless you
    /// use [`received`](Self::received).
    pub fn duration(self, duration: Duration) -> Self {
        let duration = duration.min(Duration::from_secs(5));
        self.with("Duration", duration.as_millis().to_string())
    }

    /// As if the phone of the channel had sent it, instead of sending it to the phone. The
    /// server sends a [`DTMFEnd`](crate::events::Event::DTMFEnd) when the channel reads it.
    pub fn received(self) -> Self {
        self.with("Receive", "true")
    }
}

pub(crate) fn is_digit(c: char) -> bool {
    matches!(c, '0'..='9' | '*' | '#' | 'A'..='D' | 'a'..='d')
}

action! {
    /// Asks for the registrations of the trunks in their providers, with their status. Send it
    /// with [`Manager::list`](crate::Manager::list): the answer has
    /// [`OutboundRegistrationDetail`](crate::events::Event::OutboundRegistrationDetail). The
    /// user needs the `system` or the `reporting` class in the `write` option of
    /// `manager.conf`.
    ///
    /// **The answer also has the passwords of the trunks**, in the messages `AuthDetail`.
    /// Everything that reads the events of the same manager receives them too, such as
    /// [`messages_stream`](crate::Manager::messages_stream). Do not write them to a log.
    PJSIPShowRegistrationsOutbound
}

impl PJSIPShowRegistrationsOutbound {
    /// Every registration.
    pub fn new() -> Self {
        Self::action()
    }
}

/// The server takes it for all of them, instead of the name of one.
const EVERY_REGISTRATION: &str = "*all";

action! {
    /// Registers a trunk again in its provider: it unregisters first, so for a moment the
    /// provider has nowhere to send the calls. The user needs the `system` or the `reporting`
    /// class in the `write` option of `manager.conf`.
    ///
    /// The result comes later, in the [`Registry`](crate::events::Event::Registry) event.
    PJSIPRegister
}

impl PJSIPRegister {
    /// The registration with this name in `pjsip.conf`.
    pub fn new(registration: impl Into<String>) -> Self {
        Self(one_registration(Self::action().0, registration.into()))
    }

    /// Every registration.
    pub fn every_registration() -> Self {
        Self::action().with("Registration", EVERY_REGISTRATION)
    }
}

action! {
    /// Unregisters a trunk from its provider, which does not send it more calls. It stays like
    /// that until a [`PJSIPRegister`], and a reload is not enough. If the provider does not
    /// answer, the server may register it again by itself. The user needs the `system` or the
    /// `reporting` class in the `write` option of `manager.conf`.
    ///
    /// The result comes later, in the [`Registry`](crate::events::Event::Registry) event.
    PJSIPUnregister
}

impl PJSIPUnregister {
    /// The registration with this name in `pjsip.conf`.
    pub fn new(registration: impl Into<String>) -> Self {
        Self(one_registration(Self::action().0, registration.into()))
    }

    /// Every registration. The server forgets them, so only
    /// [`PJSIPRegister::every_registration`] starts them again: it refuses the one of a single
    /// trunk. There is no event for the ones that were not registered.
    pub fn every_registration() -> Self {
        Self::action().with("Registration", EVERY_REGISTRATION)
    }
}

fn one_registration(mut action: ActionRequest, name: String) -> ActionRequest {
    if super::is_empty(&name) || super::is_word(&name, EVERY_REGISTRATION) {
        action.refuse("the name is not of one registration".to_string());
    }
    action.set_header("Registration", name);
    action
}

default_is_new!(
    PJSIPShowEndpoints,
    PJSIPShowContacts,
    PJSIPShowRegistrationsOutbound
);

into_request!(
    PJSIPShowEndpoints,
    PJSIPShowContacts,
    PJSIPShowRegistrationsOutbound,
    PJSIPRegister,
    PJSIPUnregister,
    BlindTransfer,
    Atxfer,
    CancelAtxfer,
    MuteAudio,
    PlayDTMF
);
