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

impl Default for CoreShowChannels {
    fn default() -> Self {
        Self::new()
    }
}

action! {
    /// Records a call in a file of the server. Needs the `system` class in the `write`
    /// option of `manager.conf`.
    ///
    /// The response has the ID of the recording: see [`id`](Self::id).
    MixMonitor
}

/// The variable of the channel that gets the ID of the recording.
const ID_VARIABLE: &str = "i(MIXMONITOR_ID)";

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
            .with("Options", ID_VARIABLE)
    }

    /// Adds to the end of a file that exists, instead of replacing it.
    pub fn append(self) -> Self {
        self.option('a')
    }

    /// Only records while the channel is in a bridge.
    pub fn only_bridged(self) -> Self {
        self.option('b')
    }

    fn option(mut self, option: char) -> Self {
        let mut options = self
            .0
            .header_value("Options")
            .unwrap_or_default()
            .to_string();
        if !options.contains(&format!("){option}")) && !options.ends_with(option) {
            options.push(option);
        }
        self.0.set_header("Options", options);
        self
    }

    /// The ID in a response, to stop only this recording with
    /// [`StopMixMonitor::recording`].
    pub fn id(response: &AmiResponse) -> Option<&str> {
        let id = response.fields.get("MixMonitorID");
        id.and_then(|id| id.as_str()).filter(|id| !id.is_empty())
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
    /// The arguments of `ChanSpy` for one channel.
    pub(super) fn arguments(self, channel: &str) -> String {
        // Only this channel, instead of every one whose name starts like it. Without a
        // beep, and until it hangs up.
        let options = match self {
            Self::Listen => "uqE",
            Self::Whisper => "uqEw",
            Self::Barge => "uqEB",
        };
        format!("{},{options}", escape(channel))
    }
}
