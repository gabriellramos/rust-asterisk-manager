//! Actions to list, listen to and record the calls.

use super::escape;
use crate::{ActionRequest, AmiResponse};

action! {
    /// Asks for the channels that exist now. Send it with
    /// [`Manager::list`](crate::Manager::list): the answer has
    /// [`CoreShowChannel`](crate::events::Event::CoreShowChannel).
    CoreShowChannels
}

impl CoreShowChannels {
    /// Every channel.
    pub fn new() -> Self {
        Self::action()
    }
}

action! {
    /// Records a call in a file of the server. Needs the `system` class in the `write`
    /// option of `manager.conf`.
    ///
    /// The response has the ID of the recording: see [`id`](Self::id).
    MixMonitor
}

/// The option for the ID of the recording, with the variable of the channel that gets it.
pub(crate) const RECORDING_ID: &str = "i(MIXMONITOR_ID)";

impl MixMonitor {
    /// Records the channel with this name or unique ID.
    ///
    /// The extension of `file` chooses the format, such as `call.wav`. It is relative to
    /// the `monitor` folder of the server, unless it starts with `/`, and **replaces a
    /// file that exists**. The server creates the folders that it needs. Do not use a
    /// name that a user typed.
    pub fn new(channel: impl Into<String>, file: impl Into<String>) -> Self {
        let file = file.into();
        // After a comma there would be options, and a command to run in the server.
        Self::action()
            .with_required("Channel", channel)
            .with_required("File", escape(&file))
            .with("Options", RECORDING_ID)
    }

    /// Adds to the end of a file that exists, instead of replacing it.
    pub fn append(self) -> Self {
        self.option('a')
    }

    /// Only records while the channel is in a bridge.
    pub fn only_bridged(self) -> Self {
        self.option('b')
    }

    fn option(self, option: char) -> Self {
        let mut options = self.0.values("Options").collect::<String>();
        if !options[RECORDING_ID.len()..].contains(option) {
            options.push(option);
        }
        self.with("Options", options)
    }

    /// The ID in a response, to stop only this recording with
    /// [`StopMixMonitor::recording`].
    pub fn id(response: &AmiResponse) -> Option<&str> {
        response.field("MixMonitorID").filter(|id| !id.is_empty())
    }
}

action! {
    /// Stops a recording of a channel.
    StopMixMonitor
}

impl StopMixMonitor {
    /// Stops one recording of the channel with this name or unique ID. If it has more,
    /// choose with [`recording`](Self::recording).
    pub fn new(channel: impl Into<String>) -> Self {
        Self::action().with_required("Channel", channel)
    }

    /// Only the one with this ID. See [`MixMonitor::id`].
    pub fn recording(self, id: impl Into<String>) -> Self {
        self.with_required("MixMonitorID", id)
    }
}

default_is_new!(CoreShowChannels);

into_request!(CoreShowChannels, MixMonitor, StopMixMonitor);

/// What a supervisor hears and says in the call of another channel. See
/// [`Originate::to_spy`](super::Originate::to_spy).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SpyMode {
    /// Hears the call. Nobody hears the supervisor.
    Listen,
    /// Hears the call, and only the channel that is spied hears the supervisor.
    Whisper,
    /// Hears the call, and both sides hear the supervisor.
    Barge,
}

impl SpyMode {
    /// The options of `ChanSpy`. Only for this channel, instead of every one whose name
    /// starts like it. Without a beep, and until it hangs up.
    pub(crate) fn options(self) -> &'static str {
        match self {
            Self::Listen => "uqE",
            Self::Whisper => "uqEw",
            Self::Barge => "uqEB",
        }
    }

    /// The arguments of `ChanSpy` for one channel.
    pub(super) fn arguments(self, channel: &str) -> String {
        format!("{},{}", escape(channel), self.options())
    }
}
