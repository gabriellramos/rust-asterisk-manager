//! Types for the most used actions, to send with [`Manager::send`](crate::Manager::send).
//!
//! Each one becomes an [`ActionRequest`], which can have other headers and a timeout.
//! A header that the action already has cannot be replaced there: the server uses the
//! first one.
//!
//! A required value that is empty, such as the channel, is refused before the action is
//! sent, with [`SendError::NotSent`](crate::SendError::NotSent).
//!
//! ```rust,no_run
//! # async fn example(manager: asterisk_manager::Manager) -> Result<(), asterisk_manager::SendError> {
//! use asterisk_manager::actions::{Hangup, Originate, QueuePause};
//! use asterisk_manager::ActionRequest;
//! use std::time::Duration;
//!
//! let call = Originate::to_extension("PJSIP/100", "default", "200")
//!     .caller_id("Sales <200>")
//!     .variable("CUSTOMER", "Doe, Zoë")
//!     .ring_timeout(Duration::from_secs(20));
//! manager.send(call).await?;
//!
//! manager.send(QueuePause::pause("PJSIP/100").reason("lunch")).await?;
//!
//! let hangup = ActionRequest::from(Hangup::new("PJSIP/100-00000001"));
//! manager.send(hangup.timeout(Duration::from_secs(2))).await?;
//! # Ok(())
//! # }
//! ```

#![warn(missing_docs)]

use crate::{ActionRequest, AmiResponse};
use std::time::Duration;

/// Whether the server takes the value of a header for an empty one.
fn is_empty(value: &str) -> bool {
    value.chars().all(|c| c <= ' ' || c.is_whitespace())
}

/// Whether the server reads a value as this word, which has a meaning for it. It ignores what is
/// empty before a value.
fn is_word(value: &str, word: &str) -> bool {
    value
        .trim_matches(|c: char| c <= ' ')
        .eq_ignore_ascii_case(word)
}

/// Escapes what separates or groups the arguments of the server.
pub(crate) fn escape(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for c in value.chars() {
        if matches!(c, '\\' | '"' | ',' | '(' | ')' | '[' | ']') {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

macro_rules! action {
    ($(#[$doc:meta])* $name:ident) => {
        action! { $(#[$doc])* $name = stringify!($name) }
    };
    ($(#[$doc:meta])* $name:ident = $action:expr) => {
        $(#[$doc])*
        #[derive(Debug, Clone)]
        #[must_use = "an action does nothing until it is sent"]
        pub struct $name(ActionRequest);

        // Not every action has headers.
        #[allow(dead_code)]
        impl $name {
            fn action() -> Self {
                Self(ActionRequest::new($action))
            }

            fn with(mut self, header: &str, value: impl Into<String>) -> Self {
                self.0.set_header(header, value);
                self
            }

            /// Like `with`, but refuses an empty value. The server takes it for a
            /// missing header, and could act on something else.
            fn with_required(mut self, header: &str, value: impl Into<String>) -> Self {
                let value = value.into();
                if $crate::actions::is_empty(&value) {
                    self.0.refuse(format!("header '{header}' is empty"));
                }
                self.with(header, value)
            }
        }

    };
}

macro_rules! into_request {
    ($($name:ident),*) => {
        $(impl From<$name> for ActionRequest {
            fn from(action: $name) -> Self {
                action.0
            }
        })*
    };
}

/// `Default` for the actions whose `new` has no arguments.
macro_rules! default_is_new {
    ($($name:ident),*) => {
        $(impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        })*
    };
}

/// The variable with the tenant of a channel.
pub(crate) const TENANT_VARIABLE: &str = "CHANNEL(tenantid)";

mod calls;
mod dialplan;
mod modules;
mod phones;
mod queues;
mod rooms;
mod user;

pub(crate) use calls::RECORDING_ID;
pub use calls::{CoreShowChannels, MixMonitor, SpyMode, StopMixMonitor};
pub use dialplan::{
    DialplanExtensionAdd, DialplanExtensionRemove, ExtensionState, ExtensionStateList, Reload,
    ShowDialPlan,
};
pub use modules::{Module, ModuleCheck, ModuleLoad, ModuleShow};
pub(crate) use phones::{is_digit, is_empty_list};
pub use phones::{
    Atxfer, BlindTransfer, CancelAtxfer, MuteAudio, MutedAudio, PJSIPRegister, PJSIPShowContacts,
    PJSIPShowEndpoints, PJSIPShowRegistrationsOutbound, PJSIPUnregister, PlayDTMF,
};
pub use queues::{
    QueueChangePriorityCaller, QueueMemberRingInUse, QueuePenalty, QueueReset, QueueStatus,
    QueueSummary, QueueWithdrawCaller,
};
pub use rooms::{
    ConfbridgeKick, ConfbridgeList, ConfbridgeListRooms, ConfbridgeLock, ConfbridgeMute,
    ConfbridgeStartRecord, ConfbridgeStopRecord, ConfbridgeUnlock, ConfbridgeUnmute, Park,
    ParkedCalls, Parkinglots,
};
pub use user::UserEvent;

into_request!(
    Hangup,
    Redirect,
    QueueAdd,
    QueueRemove,
    QueuePause,
    Getvar,
    Setvar
);

action! {
    /// Calls a channel, and connects it to an extension or an application when it
    /// answers.
    ///
    /// The response only says that the server accepted the call. The result comes
    /// later, in the `OriginateResponse` event with the same `ActionID` as the
    /// response. To get it as the response, see [`wait_for_answer`](Self::wait_for_answer).
    Originate
}

impl Originate {
    /// Connects the call to the first priority of an extension.
    pub fn to_extension(
        channel: impl Into<String>,
        context: impl Into<String>,
        extension: impl Into<String>,
    ) -> Self {
        Self::call(channel)
            .with_required("Context", context)
            .with_required("Exten", extension)
            .with("Priority", "1")
    }

    /// Connects the call to an application, such as `Playback` with `hello-world`.
    pub fn to_application(
        channel: impl Into<String>,
        application: impl Into<String>,
        data: impl Into<String>,
    ) -> Self {
        Self::call(channel)
            .with_required("Application", application)
            .with("Data", data)
    }

    /// Calls a supervisor, who then hears the call of the channel `spied`.
    ///
    /// `spied` is its unique ID or its whole name. In [`SpyMode::Whisper`], this is who
    /// hears the supervisor, so use the channel of the agent, as in
    /// [`AgentConnect::agent`](crate::events::AgentConnect::agent). It ends when the
    /// channel hangs up. The server needs the module `app_chanspy`.
    ///
    /// The law of many places requires that someone knows about it: there is no beep.
    pub fn to_spy(supervisor: impl Into<String>, spied: impl AsRef<str>, mode: SpyMode) -> Self {
        let spied = spied.as_ref();
        let mut call = Self::to_application(supervisor, "ChanSpy", mode.arguments(spied));
        // Without a channel, or with this name, the supervisor would hear every call.
        if is_empty(spied) || is_word(spied, "all") {
            call.0
                .refuse("channel to spy on is empty or 'all'".to_string());
        }
        call
    }

    fn call(channel: impl Into<String>) -> Self {
        Self::action()
            .with_required("Channel", channel)
            .with("Async", "true")
    }

    /// The number or the label of a priority of the extension.
    pub fn priority(self, priority: impl Into<String>) -> Self {
        self.with_required("Priority", priority)
    }

    /// Such as `Sales <200>`.
    pub fn caller_id(self, caller_id: impl Into<String>) -> Self {
        self.with("CallerID", caller_id)
    }

    /// The account code of the call.
    pub fn account(self, account: impl Into<String>) -> Self {
        self.with("Account", account)
    }

    /// Sets a variable in the new channel. Can be used several times.
    ///
    /// The channel gets the exact value, and the last one if the name repeats. In the
    /// `Variable` header of an [`ActionRequest`], a comma starts another variable, and
    /// the first value wins.
    ///
    /// The name cannot be empty or contain `=`. The server refuses the whole action if
    /// a variable has more than about 1000 bytes.
    pub fn variable(mut self, name: impl AsRef<str>, value: impl AsRef<str>) -> Self {
        let (name, value) = (name.as_ref(), value.as_ref());
        if is_empty(name) || name.contains('=') {
            self.0
                .refuse("name of a variable is empty or contains '='".to_string());
        }
        // The server applies the last one first.
        let variable = format!("{}={}", escape(name), escape(value));
        self.0.header_before("Variable", variable);
        self
    }

    /// Sets the tenant of the channel, for a server that several customers share.
    ///
    /// The first events, such as `Newchannel`, and the `OriginateResponse` still do not have
    /// it. A PJSIP endpoint can have its own, in the `tenantid` option, which they do have.
    /// The server needs the module `func_channel`, and Asterisk 20.10, 21.5 or 22.
    pub fn tenant(self, id: impl AsRef<str>) -> Self {
        self.variable(TENANT_VARIABLE, id)
    }

    /// How long the channel rings: 30 seconds by default.
    pub fn ring_timeout(self, timeout: Duration) -> Self {
        let milliseconds = timeout.as_millis().min(i32::MAX as u128);
        self.with("Timeout", milliseconds.to_string())
    }

    /// The codecs that the channel may use, separated by commas.
    pub fn codecs(self, codecs: impl Into<String>) -> Self {
        self.with("Codecs", codecs)
    }

    /// Connects the audio before the answer. Only for a call to an extension.
    pub fn early_media(self) -> Self {
        self.with("Earlymedia", "true")
    }

    /// The unique ID of the new channel, instead of one made by the server.
    pub fn channel_id(self, id: impl Into<String>) -> Self {
        self.with("ChannelId", id)
    }

    /// The unique ID of the second half of a `Local` channel.
    pub fn other_channel_id(self, id: impl Into<String>) -> Self {
        self.with("OtherChannelId", id)
    }

    /// Makes the response wait until the call is answered or fails.
    ///
    /// Until then, the server holds the events and the other actions of the
    /// connection. Use it only in a connection for this.
    pub fn wait_for_answer(self) -> Self {
        self.with("Async", "false")
    }
}

impl From<Originate> for ActionRequest {
    fn from(call: Originate) -> Self {
        let ring_time = call.0.server_time();
        if ring_time == Duration::ZERO {
            return call.0;
        }
        // The response comes after the call rings.
        let timeout = call.0.timeout + ring_time;
        call.0.timeout(timeout)
    }
}

action! {
    /// Hangs up a channel.
    Hangup
}

impl Hangup {
    /// Hangs up the channel with this name or unique ID, or the ones whose name matches
    /// a regular expression between slashes, such as `/^PJSIP\/100-/`.
    pub fn new(channel: impl Into<String>) -> Self {
        Self::action().with_required("Channel", channel)
    }

    /// The Q.850 cause, up to 127, such as 16 for a normal clearing or 17 for busy.
    pub fn cause(self, cause: u8) -> Self {
        self.with("Cause", cause.min(127).to_string())
    }
}

action! {
    /// Transfers a channel to an extension.
    Redirect
}

impl Redirect {
    /// Transfers to the first priority of the extension.
    pub fn new(
        channel: impl Into<String>,
        context: impl Into<String>,
        extension: impl Into<String>,
    ) -> Self {
        Self::action()
            .with_required("Channel", channel)
            .with_required("Context", context)
            .with_required("Exten", extension)
            .with("Priority", "1")
    }

    /// The number or the label of a priority of the extension.
    pub fn priority(self, priority: impl Into<String>) -> Self {
        self.with_required("Priority", priority)
    }

    /// Transfers another channel at the same time, such as the other side of the
    /// call, to the same extension.
    pub fn extra_channel(self, channel: impl Into<String>) -> Self {
        self.with_required("ExtraChannel", channel)
    }

    /// Transfers another channel at the same time, to its own extension.
    pub fn extra_channel_to(
        self,
        channel: impl Into<String>,
        context: impl Into<String>,
        extension: impl Into<String>,
        priority: impl Into<String>,
    ) -> Self {
        self.extra_channel(channel)
            .with_required("ExtraContext", context)
            .with_required("ExtraExten", extension)
            .with_required("ExtraPriority", priority)
    }
}

action! {
    /// Adds a member to a queue.
    QueueAdd
}

impl QueueAdd {
    /// `interface` is what the queue calls, such as `PJSIP/100`.
    pub fn new(queue: impl Into<String>, interface: impl Into<String>) -> Self {
        Self::action()
            .with_required("Queue", queue)
            .with_required("Interface", interface)
    }

    /// The queue calls the members with a lower penalty first.
    pub fn penalty(self, penalty: u32) -> Self {
        self.with("Penalty", penalty.min(i32::MAX as u32).to_string())
    }

    /// Adds it paused.
    pub fn paused(self) -> Self {
        self.with("Paused", "true")
    }

    /// Why it is paused, as the events show it. Use it with [`paused`](Self::paused).
    pub fn reason(self, reason: impl Into<String>) -> Self {
        self.with("Reason", reason)
    }

    /// The name of the member in the events and in the log.
    pub fn member_name(self, name: impl Into<String>) -> Self {
        self.with("MemberName", name)
    }

    /// The device whose state says if the member is available, if it is not the
    /// interface.
    pub fn state_interface(self, interface: impl Into<String>) -> Self {
        self.with("StateInterface", interface)
    }

    /// How long the member rests after each call, in whole seconds.
    pub fn wrapup_time(self, time: Duration) -> Self {
        let seconds = time.as_secs().min(i32::MAX as u64);
        self.with("Wrapuptime", seconds.to_string())
    }
}

action! {
    /// Removes a member that was added to a queue. It cannot remove the ones of
    /// `queues.conf`.
    QueueRemove
}

impl QueueRemove {
    /// `interface` is what the queue calls, such as `PJSIP/100`.
    pub fn new(queue: impl Into<String>, interface: impl Into<String>) -> Self {
        Self::action()
            .with_required("Queue", queue)
            .with_required("Interface", interface)
    }
}

action! {
    /// Pauses a member, so that the queues do not call it, or ends its pause. Acts on
    /// every queue of the member, unless [`queue`](Self::queue) chooses one.
    QueuePause
}

impl QueuePause {
    /// Starts a pause.
    pub fn pause(interface: impl Into<String>) -> Self {
        Self::action()
            .with_required("Interface", interface)
            .with("Paused", "true")
    }

    /// Ends the pause.
    pub fn unpause(interface: impl Into<String>) -> Self {
        Self::action()
            .with_required("Interface", interface)
            .with("Paused", "false")
    }

    /// Only in this queue.
    pub fn queue(self, queue: impl Into<String>) -> Self {
        self.with_required("Queue", queue)
    }

    /// Why, as the events show it.
    pub fn reason(self, reason: impl Into<String>) -> Self {
        self.with("Reason", reason)
    }
}

action! {
    /// Reads a variable or a function. Use [`value`](Self::value) to get it from the
    /// response.
    Getvar
}

impl Getvar {
    /// Reads a global variable.
    pub fn global(name: impl Into<String>) -> Self {
        Self::action().with_required("Variable", name)
    }

    /// Reads a variable of a channel.
    pub fn of_channel(channel: impl Into<String>, name: impl Into<String>) -> Self {
        Self::global(name).with_required("Channel", channel)
    }

    /// The value in a response, without the spaces around it. It is empty if the
    /// variable is empty or does not exist, and then the response has no `Value`.
    pub fn value(response: &AmiResponse) -> &str {
        response.field("Value").unwrap_or_default()
    }
}

action! {
    /// Sets a variable or a function.
    Setvar
}

impl Setvar {
    /// Sets a global variable.
    pub fn global(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self::action()
            .with_required("Variable", name)
            .with("Value", value)
    }

    /// Sets a variable of a channel.
    pub fn of_channel(
        channel: impl Into<String>,
        name: impl Into<String>,
        value: impl Into<String>,
    ) -> Self {
        Self::global(name, value).with_required("Channel", channel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AmiError;

    fn headers(action: impl Into<ActionRequest>) -> Vec<String> {
        let (message, _) = action.into().serialize().unwrap();
        let lines = message.lines().filter(|line| !line.is_empty());
        lines
            .filter(|line| !line.starts_with("ActionID: "))
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn test_later_calls_replace_a_header_except_the_variables() {
        let call = Originate::to_extension("PJSIP/100", "default", "200")
            .priority("start")
            .caller_id("a")
            .caller_id("b")
            .variable("A", "1")
            .variable("A", "2");
        let expected = [
            "Action: Originate",
            "Channel: PJSIP/100",
            "Async: true",
            "Context: default",
            "Exten: 200",
            "Priority: start",
            "CallerID: b",
            "Variable: A=2",
            "Variable: A=1",
        ];
        assert_eq!(headers(call), expected);
    }

    #[test]
    fn test_times_have_the_unit_of_the_server() {
        let call = Originate::to_application("a", "b", "c").ring_timeout(Duration::from_secs(5));
        assert!(headers(call).contains(&"Timeout: 5000".to_string()));
        let forever = Originate::to_application("a", "b", "c").ring_timeout(Duration::MAX);
        assert!(headers(forever).contains(&"Timeout: 2147483647".to_string()));
        let member = QueueAdd::new("a", "b").wrapup_time(Duration::from_secs(5));
        assert!(headers(member).contains(&"Wrapuptime: 5".to_string()));
    }

    #[test]
    fn test_action_that_waits_for_the_answer_has_time_for_it() {
        let timeout = |call: Originate| ActionRequest::from(call).timeout;
        let call = Originate::to_application("a", "b", "c");
        let default = timeout(call.clone());
        assert_eq!(default, ActionRequest::new("Ping").timeout);
        let waits = call.wait_for_answer();
        assert_eq!(timeout(waits.clone()), default + Duration::from_secs(30));
        let waits = waits.ring_timeout(Duration::from_secs(5));
        assert_eq!(timeout(waits), default + Duration::from_secs(5));
    }

    #[test]
    fn test_line_breaks_are_refused() {
        let hangup = ActionRequest::from(Hangup::new("a\r\nAction: Logoff"));
        assert!(hangup.serialize().is_err());
        let call = Originate::to_application("a", "b", "c").variable("A", "1\r\nExten: 2");
        assert!(ActionRequest::from(call).serialize().is_err());
    }

    #[test]
    fn test_variables_are_escaped_and_the_last_one_wins() {
        // The server applies the last header first.
        let call = Originate::to_application("a", "b", "c")
            .variable("A", "1")
            .variable("B", r#"x,ADMIN=1 "y" \"#)
            .variable("A,ADMIN", "2")
            .account("acme");
        let expected = [
            r"Variable: A\,ADMIN=2",
            r#"Variable: B=x\,ADMIN=1 \"y\" \\"#,
            "Variable: A=1",
        ];
        let headers = headers(call);
        let variables: Vec<_> = headers.iter().filter(|h| h.starts_with("Var")).collect();
        assert_eq!(variables, expected);
    }

    #[test]
    fn test_what_would_act_on_something_else_is_refused() {
        let refused = |action: ActionRequest| {
            let error = action.serialize().unwrap_err();
            assert!(matches!(error, AmiError::SerializeError(_)), "{error}");
        };
        let call = || Originate::to_application("a", "b", "");
        call().0.serialize().unwrap();
        refused(call().variable("A=B", "1").into());
        refused(call().variable(" ", "1").into());
        refused(Originate::to_application("a", "", "").into());
        refused(Originate::to_extension("a", "b", "").into());
        refused(Hangup::new("").into());
        refused(Redirect::new("a", "b", "c").extra_channel("").into());
        // The server skips the control characters too.
        refused(Getvar::of_channel("\u{1}", "A").into());
        // These would act on every queue, or on a global variable.
        refused(QueuePause::pause("a").queue(" ").into());
        refused(Getvar::of_channel("", "A").into());
        refused(Setvar::of_channel("", "A", "1").into());
        // An empty value is valid.
        let clear = ActionRequest::from(Setvar::global("A", ""));
        clear.serialize().unwrap();
        // It stays refused, even if a later call has a value.
        refused(QueuePause::pause("a").queue("").queue("b").into());
    }

    #[test]
    fn test_numbers_fit_in_the_ones_of_the_server() {
        let member = QueueAdd::new("a", "b")
            .penalty(u32::MAX)
            .wrapup_time(Duration::MAX);
        let headers = headers(member);
        assert!(headers.contains(&"Penalty: 2147483647".to_string()));
        assert!(headers.contains(&"Wrapuptime: 2147483647".to_string()));
    }

    #[test]
    fn test_every_required_value_is_checked() {
        type Build = fn([&str; 4]) -> ActionRequest;
        // How many values each one requires.
        let actions: [(usize, Build); 49] = [
            (3, |v| Originate::to_extension(v[0], v[1], v[2]).into()),
            (2, |v| Originate::to_application(v[0], v[1], "").into()),
            (1, |v| {
                Originate::to_extension("a", "b", "c").priority(v[0]).into()
            }),
            (1, |v| Hangup::new(v[0]).into()),
            (3, |v| Redirect::new(v[0], v[1], v[2]).into()),
            (1, |v| Redirect::new("a", "b", "c").priority(v[0]).into()),
            (4, |v| {
                let redirect = Redirect::new("a", "b", "c");
                redirect.extra_channel_to(v[0], v[1], v[2], v[3]).into()
            }),
            (2, |v| QueueAdd::new(v[0], v[1]).into()),
            (2, |v| QueueRemove::new(v[0], v[1]).into()),
            (1, |v| QueuePause::pause(v[0]).into()),
            (1, |v| QueuePause::unpause(v[0]).into()),
            (1, |v| Getvar::global(v[0]).into()),
            (2, |v| Getvar::of_channel(v[0], v[1]).into()),
            (2, |v| Setvar::of_channel(v[0], v[1], "").into()),
            (1, |v| QueueStatus::new().queue(v[0]).into()),
            (1, |v| QueueStatus::new().member(v[0]).into()),
            (1, |v| QueueSummary::new().queue(v[0]).into()),
            (2, |v| QueuePenalty::new(v[0], 1).queue(v[1]).into()),
            (2, |v| {
                QueueMemberRingInUse::new(v[0], true).queue(v[1]).into()
            }),
            (1, |v| QueueReset::queue(v[0]).into()),
            (2, |v| QueueWithdrawCaller::new(v[0], v[1]).into()),
            (2, |v| QueueChangePriorityCaller::new(v[0], v[1], 1).into()),
            (2, |v| MixMonitor::new(v[0], v[1]).into()),
            (2, |v| StopMixMonitor::new(v[0]).recording(v[1]).into()),
            (1, |v| Reload::module(v[0]).into()),
            (1, |v| ModuleLoad::load(v[0]).into()),
            (3, |v| BlindTransfer::new(v[0], v[1]).context(v[2]).into()),
            (3, |v| Atxfer::new(v[0], v[1]).context(v[2]).into()),
            (1, |v| CancelAtxfer::new(v[0]).into()),
            (1, |v| MuteAudio::mute(v[0], MutedAudio::Both).into()),
            (1, |v| PlayDTMF::new(v[0], '1').into()),
            (1, |v| ModuleLoad::unload(v[0]).into()),
            (1, |v| ModuleCheck::new(v[0]).into()),
            (1, |v| ModuleShow::like(v[0]).into()),
            (2, |v| {
                ShowDialPlan::new().context(v[0]).extension(v[1]).into()
            }),
            (3, |v| {
                DialplanExtensionAdd::new(v[0], v[1], 1, v[2], "").into()
            }),
            (3, |v| DialplanExtensionAdd::hint(v[0], v[1], v[2]).into()),
            (3, |v| {
                DialplanExtensionRemove::new(v[0], v[1])
                    .priority(v[2])
                    .into()
            }),
            (2, |v| ExtensionState::new(v[0], v[1]).into()),
            (1, |v| ConfbridgeList::new(v[0]).into()),
            (2, |v| ConfbridgeMute::new(v[0], v[1]).into()),
            (2, |v| ConfbridgeUnmute::new(v[0], v[1]).into()),
            (2, |v| ConfbridgeKick::new(v[0], v[1]).into()),
            (1, |v| ConfbridgeKick::everyone(v[0]).into()),
            (1, |v| ConfbridgeLock::new(v[0]).into()),
            (1, |v| ConfbridgeUnlock::new(v[0]).into()),
            (2, |v| ConfbridgeStartRecord::new(v[0]).file(v[1]).into()),
            (1, |v| ConfbridgeStopRecord::new(v[0]).into()),
            (3, |v| {
                let park = Park::new(v[0]).parking_lot(v[1]);
                park.return_to(v[2]).into()
            }),
        ];
        for (index, (required, build)) in actions.into_iter().enumerate() {
            let valid = ["1", "2", "3", "4"];
            build(valid).serialize().unwrap();
            for missing in 0..required {
                let mut values = valid;
                values[missing] = "";
                assert!(build(values).serialize().is_err(), "{index} {missing}");
            }
        }
    }

    #[test]
    fn test_optional_values_have_the_headers_of_the_server() {
        let optional = |action: ActionRequest, expected: &[&str]| {
            let headers = headers(action);
            for header in expected {
                assert!(headers.iter().any(|h| h == header), "{header}");
            }
        };
        let call = Originate::to_extension("a", "b", "c")
            .early_media()
            .codecs("ulaw,alaw")
            .account("d")
            .channel_id("1")
            .other_channel_id("2");
        let expected = [
            "Earlymedia: true",
            "Codecs: ulaw,alaw",
            "Account: d",
            "ChannelId: 1",
            "OtherChannelId: 2",
        ];
        optional(call.into(), &expected);
        optional(Hangup::new("a").cause(17).into(), &["Cause: 17"]);
        // The server ignores a cause above this one.
        optional(Hangup::new("a").cause(200).into(), &["Cause: 127"]);
        let member = QueueAdd::new("a", "b").paused().reason("lunch");
        optional(member.into(), &["Paused: true", "Reason: lunch"]);
        let member = headers(QueueAdd::new("a", "b").paused());
        assert!(!member.iter().any(|header| header.starts_with("Reason")));
    }

    #[test]
    fn test_supervisor_hears_only_one_channel() {
        let data = |spied: &str, mode| {
            let call = headers(Originate::to_spy("PJSIP/9", spied, mode));
            assert!(call.contains(&"Application: ChanSpy".to_string()));
            let data = call.iter().find_map(|header| header.strip_prefix("Data: "));
            data.unwrap().to_string()
        };
        assert_eq!(data("1.1", SpyMode::Listen), "1.1,uqE");
        assert_eq!(data("1.1", SpyMode::Whisper), "1.1,uqEw");
        assert_eq!(data("1.1", SpyMode::Barge), "1.1,uqEB");
        // It cannot add options.
        assert_eq!(data("1.1,B", SpyMode::Listen), r"1.1\,B,uqE");
        // These would be every call.
        for spied in ["", " ", "all", "ALL ", "all\u{1}", "\u{1}", "all\0", "\0x"] {
            let call = Originate::to_spy("PJSIP/9", spied, SpyMode::Listen);
            assert!(ActionRequest::from(call).serialize().is_err(), "{spied:?}");
        }
    }

    #[test]
    fn test_id_of_a_recording_is_not_empty() {
        let response = |id: &str| AmiResponse {
            response: "Success".to_string(),
            action_id: None,
            message: None,
            command_output: None,
            fields: [("MixMonitorID".to_string(), id.into())].into(),
        };
        assert_eq!(MixMonitor::id(&response("0x1")), Some("0x1"));
        assert_eq!(MixMonitor::id(&response("")), None);
    }

    #[test]
    fn test_name_of_a_recording_cannot_run_a_command() {
        let record = |file: &str| MixMonitor::new("PJSIP/1-1", file);
        let expected = [
            "Action: MixMonitor",
            "Channel: PJSIP/1-1",
            r"File: a.wav\,\,touch /tmp/x",
            "Options: i(MIXMONITOR_ID)",
        ];
        assert_eq!(headers(record("a.wav,,touch /tmp/x")), expected);
        // An open one would hide the options that follow.
        let grouped = headers(record("a(b[c.wav"));
        assert!(grouped.contains(&r"File: a\(b\[c.wav".to_string()));
        let options = |action: MixMonitor| headers(action).pop().unwrap();
        let both = "Options: i(MIXMONITOR_ID)ab";
        assert_eq!(options(record("a").append().only_bridged()), both);
        assert_eq!(options(record("a").append().only_bridged().append()), both);
        assert!(ActionRequest::from(record("")).serialize().is_err());
    }

    #[test]
    fn test_queue_actions_have_the_headers_of_the_server() {
        let lines = |action: ActionRequest| headers(action).join("|");
        assert_eq!(lines(QueueStatus::new().into()), "Action: QueueStatus");
        assert_eq!(
            lines(QueueStatus::new().queue("a").member("b").into()),
            "Action: QueueStatus|Queue: a|Member: b"
        );
        assert_eq!(
            lines(QueueSummary::new().queue("a").into()),
            "Action: QueueSummary|Queue: a"
        );
        assert_eq!(
            lines(QueuePenalty::new("a", u32::MAX).queue("b").into()),
            "Action: QueuePenalty|Interface: a|Penalty: 2147483647|Queue: b"
        );
        assert_eq!(
            lines(QueueMemberRingInUse::new("a", false).queue("b").into()),
            "Action: QueueMemberRingInUse|Interface: a|RingInUse: no|Queue: b"
        );
        assert_eq!(
            lines(QueueReset::every_queue().into()),
            "Action: QueueReset"
        );
        assert_eq!(
            lines(QueueReset::queue("a").into()),
            "Action: QueueReset|Queue: a"
        );
        assert_eq!(
            lines(QueueWithdrawCaller::new("a", "b").info("c").into()),
            "Action: QueueWithdrawCaller|Queue: a|Caller: b|WithdrawInfo: c"
        );
        assert_eq!(
            lines(
                QueueChangePriorityCaller::new("a", "b", -1)
                    .immediately()
                    .into()
            ),
            "Action: QueueChangePriorityCaller|Queue: a|Caller: b|Priority: -1|Immediate: yes"
        );
        assert_eq!(
            lines(StopMixMonitor::new("a").recording("0x1").into()),
            "Action: StopMixMonitor|Channel: a|MixMonitorID: 0x1"
        );
        assert_eq!(
            lines(CoreShowChannels::new().into()),
            "Action: CoreShowChannels"
        );
    }

    #[test]
    fn test_dialplan_actions_have_the_headers_of_the_server() {
        let lines = |action: ActionRequest| headers(action).join("|");
        assert_eq!(
            lines(Reload::dialplan().into()),
            "Action: Reload|Module: pbx_config"
        );
        assert_eq!(lines(Reload::every_module().into()), "Action: Reload");
        assert_eq!(
            lines(ShowDialPlan::new().context("a").extension("1").into()),
            "Action: ShowDialPlan|Context: a|Extension: 1"
        );
        assert_eq!(
            lines(
                DialplanExtensionAdd::new("a", "1", 2, "Dial", "x,30")
                    .replace()
                    .into()
            ),
            "Action: DialplanExtensionAdd|Context: a|Extension: 1|Priority: 2|\
             Application: Dial|ApplicationData: x,30|Replace: yes"
        );
        assert_eq!(
            lines(DialplanExtensionAdd::hint("a", "1", "PJSIP/1").into()),
            "Action: DialplanExtensionAdd|Context: a|Extension: 1|Priority: hint|\
             Application: PJSIP/1"
        );
        assert_eq!(
            lines(DialplanExtensionRemove::new("a", "1").priority("2").into()),
            "Action: DialplanExtensionRemove|Context: a|Extension: 1|Priority: 2"
        );
        assert_eq!(
            lines(ExtensionState::new("a", "1").into()),
            "Action: ExtensionState|Context: a|Exten: 1"
        );
        assert_eq!(
            lines(ExtensionStateList::new().into()),
            "Action: ExtensionStateList"
        );
    }

    #[test]
    fn test_value_that_the_server_would_cut_is_refused() {
        // It reads up to the NUL, so this would be every queue.
        let reset = ActionRequest::from(QueueReset::queue("\0x"));
        assert!(reset.serialize().is_err());
        assert!(ActionRequest::new("Ping")
            .header("A\0", "")
            .serialize()
            .is_err());
        let first = DialplanExtensionAdd::new("a", "1", 0, "NoOp", "");
        assert!(ActionRequest::from(first).serialize().is_err());
    }

    #[test]
    fn test_module_actions_have_the_headers_of_the_server() {
        let lines = |action: ActionRequest| headers(action).join("|");
        // The server only finds the file with its whole name.
        for (action, expected) in [
            (ModuleLoad::load("app_echo"), "app_echo.so|LoadType: load"),
            (
                ModuleLoad::unload("app_echo.so"),
                "app_echo.so|LoadType: unload",
            ),
            (
                ModuleLoad::refresh("app_echo"),
                "app_echo.so|LoadType: refresh",
            ),
        ] {
            let expected = format!("Action: ModuleLoad|Module: {expected}");
            assert_eq!(lines(action.into()), expected);
        }
        assert_eq!(
            lines(ModuleCheck::new("app_echo").into()),
            "Action: ModuleCheck|Module: app_echo"
        );
        assert_eq!(
            lines(ModuleShow::new().into()),
            "Action: Command|Command: module show"
        );
        assert_eq!(
            lines(ModuleShow::like("res_pjsip.so").into()),
            "Action: Command|Command: module show like res_pjsip.so"
        );
        for text in ["", "a b", "\"a\"", "a;b", "a\tb"] {
            let show = ActionRequest::from(ModuleShow::like(text));
            assert!(show.serialize().is_err(), "{text:?}");
        }
    }

    #[test]
    fn test_table_of_modules_is_read() {
        let output = "\
Module                         Description                              Use Count  Status      Support Level
chan_pjsip.so                  PJSIP Channel Driver                     42         Running              core
res_pjsip_endpoint_identifier_user.so PJSIP username endpoint identifier       0          Running              core
format_pcm.so                  Raw/Sun uLaw/ALaw 8KHz (PCM,PCMA,AU), G. 0          Running              core
res_odbc.so                    ODBC resource                            0          Not Running      extended
x.so                                                                    1          Running           unknown
41 modules loaded";
        let response = AmiResponse {
            response: "Success".to_string(),
            action_id: None,
            message: None,
            command_output: Some(output.lines().map(String::from).collect()),
            fields: Default::default(),
        };
        let modules = ModuleShow::modules(&response);
        let read: Vec<_> = modules
            .iter()
            .map(|m| {
                let text = (m.name.as_str(), m.description.as_str());
                (text, m.use_count, m.is_running, m.support_level.as_str())
            })
            .collect();
        let long = "res_pjsip_endpoint_identifier_user.so";
        let cut = "Raw/Sun uLaw/ALaw 8KHz (PCM,PCMA,AU), G.";
        assert_eq!(
            read,
            [
                (("chan_pjsip.so", "PJSIP Channel Driver"), 42, true, "core"),
                (
                    (long, "PJSIP username endpoint identifier"),
                    0,
                    true,
                    "core"
                ),
                (("format_pcm.so", cut), 0, true, "core"),
                (("res_odbc.so", "ODBC resource"), 0, false, "extended"),
                (("x.so", ""), 1, true, "unknown"),
            ]
        );
    }

    #[test]
    fn test_phone_actions_have_the_headers_of_the_server() {
        let lines = |action: ActionRequest| headers(action).join("|");
        for (action, expected) in [
            (PJSIPShowEndpoints::new().into(), "PJSIPShowEndpoints"),
            (PJSIPShowContacts::new().into(), "PJSIPShowContacts"),
            (
                UserEvent::new("Ticket")
                    .field("Number", "7")
                    .field("Number", "8")
                    .into(),
                "UserEvent|UserEvent: Ticket|Number: 7|Number: 8",
            ),
            (
                PJSIPShowRegistrationsOutbound::new().into(),
                "PJSIPShowRegistrationsOutbound",
            ),
            (
                PJSIPRegister::new("a").into(),
                "PJSIPRegister|Registration: a",
            ),
            (
                PJSIPUnregister::new("a").into(),
                "PJSIPUnregister|Registration: a",
            ),
            (
                PJSIPRegister::every_registration().into(),
                "PJSIPRegister|Registration: *all",
            ),
            (
                PJSIPUnregister::every_registration().into(),
                "PJSIPUnregister|Registration: *all",
            ),
            (
                BlindTransfer::new("a", "x1").context("c").into(),
                "BlindTransfer|Channel: a|Exten: x1|Context: c",
            ),
            (
                Atxfer::new("a", "1*#D").context("c").into(),
                "Atxfer|Channel: a|Exten: 1*#D|Context: c",
            ),
            (CancelAtxfer::new("a").into(), "CancelAtxfer|Channel: a"),
            (
                MuteAudio::mute("a", MutedAudio::Said).into(),
                "MuteAudio|Channel: a|Direction: in|State: on",
            ),
            (
                MuteAudio::mute("a", MutedAudio::Heard).into(),
                "MuteAudio|Channel: a|Direction: out|State: on",
            ),
            (
                MuteAudio::unmute("a", MutedAudio::Both).into(),
                "MuteAudio|Channel: a|Direction: all|State: off",
            ),
            (
                PlayDTMF::new("a", '#')
                    .duration(Duration::from_millis(250))
                    .received()
                    .into(),
                "PlayDTMF|Channel: a|Digit: #|Duration: 250|Receive: true",
            ),
            // The connection waits for it.
            (
                PlayDTMF::new("a", '1').duration(Duration::MAX).into(),
                "PlayDTMF|Channel: a|Digit: 1|Duration: 5000",
            ),
        ] {
            assert_eq!(lines(action), format!("Action: {expected}"));
        }
        for action in [
            Atxfer::new("a", "sales").into(),
            PJSIPRegister::new("*all").into(),
            PJSIPUnregister::new("*all").into(),
            PJSIPUnregister::new(" \t*all").into(),
            ConfbridgeKick::new("a", " all").into(),
            ConfbridgeMute::new("a", "\tParticipants").into(),
            PJSIPUnregister::new("").into(),
            UserEvent::new(" ").into(),
            UserEvent::new("a").field("action", "Logoff").into(),
            UserEvent::new("a").field("UserEvent", "b").into(),
            UserEvent::new("a").field("ActionID", "b").into(),
            UserEvent::new("a").field("Event", "Hangup").into(),
            UserEvent::new("a").field("", "b").into(),
            UserEvent::new("a").field("a:b", "c").into(),
            Atxfer::new("a", "1 2").into(),
            BlindTransfer::new("a", "9@b").into(),
            BlindTransfer::new("a", "9/n").into(),
            PlayDTMF::new("a", 'x').into(),
            PlayDTMF::new("a", ' ').into(),
        ] {
            let action: ActionRequest = action;
            assert!(action.serialize().is_err(), "{action:?}");
        }
    }

    #[test]
    fn test_conference_actions_have_the_headers_of_the_server() {
        let lines = |action: ActionRequest| headers(action).join("|");
        for (action, expected) in [
            (ConfbridgeListRooms::new().into(), "ConfbridgeListRooms"),
            (
                ConfbridgeList::new("a").into(),
                "ConfbridgeList|Conference: a",
            ),
            (
                ConfbridgeMute::new("a", "b").into(),
                "ConfbridgeMute|Conference: a|Channel: b",
            ),
            (
                ConfbridgeMute::non_admins("a").into(),
                "ConfbridgeMute|Conference: a|Channel: participants",
            ),
            (
                ConfbridgeUnmute::everyone("a").into(),
                "ConfbridgeUnmute|Conference: a|Channel: all",
            ),
            (
                ConfbridgeKick::new("a", "b").into(),
                "ConfbridgeKick|Conference: a|Channel: b",
            ),
            (
                ConfbridgeLock::new("a").into(),
                "ConfbridgeLock|Conference: a",
            ),
            (
                ConfbridgeUnlock::new("a").into(),
                "ConfbridgeUnlock|Conference: a",
            ),
            (
                ConfbridgeStartRecord::new("a").into(),
                "ConfbridgeStartRecord|Conference: a",
            ),
            // The server would run what comes after the second comma.
            (
                ConfbridgeStartRecord::new("a")
                    .file("b.wav,,touch x")
                    .into(),
                r"ConfbridgeStartRecord|Conference: a|RecordFile: b.wav\,\,touch x",
            ),
            (
                ConfbridgeStopRecord::new("a").into(),
                "ConfbridgeStopRecord|Conference: a",
            ),
        ] {
            assert_eq!(lines(action), format!("Action: {expected}"));
        }
        // The name of a channel cannot be the one of everybody.
        for action in [
            ConfbridgeKick::new("a", "all").into(),
            ConfbridgeKick::new("a", "ALL").into(),
            ConfbridgeMute::new("a", "Participants").into(),
        ] {
            let action: ActionRequest = action;
            assert!(action.serialize().is_err(), "{action:?}");
        }
    }

    #[test]
    fn test_parking_actions_have_the_headers_of_the_server() {
        let lines = |action: ActionRequest| headers(action).join("|");
        let ms = |ms| Park::new("a").time_limit(Duration::from_millis(ms)).into();
        for (action, expected) in [
            (Parkinglots::new().into(), "Parkinglots"),
            (ParkedCalls::new().into(), "ParkedCalls"),
            (
                ParkedCalls::new().parking_lot("a").into(),
                "ParkedCalls|ParkingLot: a",
            ),
            (
                Park::new("a")
                    .parking_lot("b")
                    .space(701)
                    .return_to("c")
                    .into(),
                "Park|Channel: a|Parkinglot: b|ParkingSpace: 701|TimeoutChannel: c",
            ),
            (ms(45_000), "Park|Channel: a|Timeout: 45000"),
            // Zero would be without a limit.
            (ms(0), "Park|Channel: a|Timeout: 1000"),
            (
                Park::new("a").time_limit(Duration::MAX).into(),
                "Park|Channel: a|Timeout: 2147483647",
            ),
            (
                Park::new("a").without_time_limit().into(),
                "Park|Channel: a|Timeout: 0",
            ),
        ] {
            assert_eq!(lines(action), format!("Action: {expected}"));
        }
        // After the comma there would be options, and the server dials the channel.
        for park in [
            Park::new("a").parking_lot("b,t(0)"),
            Park::new("a").return_to("PJSIP/1-01,30,U(x)-1"),
            Park::new("a").return_to("PJSIP/1&PJSIP/2-01"),
            Park::new("a").return_to("PJSIP/1${SHELL(touch x)}-01"),
        ] {
            assert!(
                ActionRequest::from(park.clone()).serialize().is_err(),
                "{park:?}"
            );
        }
    }
}
