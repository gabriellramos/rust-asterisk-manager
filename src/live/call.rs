//! A call, and what happened to it.

use std::time::{Duration, SystemTime};

/// A call, with every channel that took part and what happened to it.
///
/// It goes on until its last channel ends, also if the first one ends before, as in a
/// transfer. Calls that are joined become one.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Call {
    /// The `linkedid` of its channels, which is the unique ID of the first one.
    pub id: String,
    /// The IDs of the calls that were joined to this one, for example by a transfer.
    pub joined: Vec<String>,
    /// When the first channel was created. If it is not complete, when it was seen.
    pub started: SystemTime,
    /// When the last channel ended. `None` if it goes on, or if it is not known.
    pub ended: Option<SystemTime>,
    /// Whether it has everything. It does not if it started before the connection, or if
    /// events were lost during it.
    pub is_complete: bool,
    /// The channels, in the order of their creation.
    pub channels: Vec<CallChannel>,
    /// What happened, in the order of the start of each step. Several can go on at once.
    pub steps: Vec<Step>,
    /// How many steps were left out, because it had more than 1,000: first the oldest agents
    /// that did not answer.
    pub omitted_steps: usize,
    /// Without them, the direction is not known.
    pub(super) has_trunks: bool,
}

/// A channel of a [`Call`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CallChannel {
    /// The ID of the channel, which does not change.
    pub uniqueid: String,
    /// Its last name, such as `PJSIP/100-00000001`.
    pub name: String,
    /// What it is.
    pub kind: ChannelKind,
    /// Its number.
    pub caller_id_number: Option<String>,
    /// Its name for the other side.
    pub caller_id_name: Option<String>,
    /// The extension where it started. For the one that calls, it is what was dialed.
    pub extension: Option<String>,
    /// The tenant, for a server that several customers share.
    pub tenant_id: Option<String>,
    /// When it was created.
    pub started: SystemTime,
    /// When it was answered.
    pub answered: Option<SystemTime>,
    /// When it ended.
    pub ended: Option<SystemTime>,
    /// The Q.850 cause of its end.
    /// [`HangupCause::from_number`](crate::events::HangupCause::from_number) has its name.
    pub cause: Option<u32>,
}

/// What a channel of a [`Call`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ChannelKind {
    /// Any other one, such as a phone. Without [`Live::trunks`](super::Live::trunks), also a
    /// trunk.
    Device,
    /// Of a line to other servers. See [`Live::trunks`](super::Live::trunks).
    Trunk,
    /// One of the two halves of a `Local`, which only joins two parts of the dialplan.
    Local,
}

/// Where a [`Call`] comes from and goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Direction {
    /// It came in by a trunk.
    Inbound,
    /// It went out by a trunk.
    Outbound,
    /// It has no trunk.
    Internal,
}

/// A part of a [`Call`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Step {
    /// When it started.
    pub started: SystemTime,
    /// When it ended. `None` if it goes on, or if it is not known.
    pub ended: Option<SystemTime>,
    /// The unique ID of the channel that does it. See [`Call::channel`].
    pub uniqueid: String,
    /// What it does.
    pub activity: Activity,
}

/// What happens in a [`Step`]. The channels are their `uniqueid`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Activity {
    /// A menu (IVR) waits for digits, with `Background`, `WaitExten` or `Read`.
    #[non_exhaustive]
    Menu {
        /// Where it is in the dialplan.
        context: String,
        /// Where it is in the dialplan.
        extension: String,
        /// What the caller pressed. It can be a password, if the dialplan reads one with
        /// `Read`.
        digits: String,
        /// The extension where the call went in the same context: the option, `i` for a wrong
        /// one, or `t` for none. `None` if it went to another context or ended.
        choice: Option<String>,
    },
    /// Waits in a queue.
    #[non_exhaustive]
    Queue {
        /// The name of the queue.
        queue: String,
        /// How it ended. `None` while it waits, or if it is not known. If the caller leaves
        /// with a key, it is only known at the end of the call.
        outcome: Option<QueueOutcome>,
    },
    /// Calls another channel, which rings.
    #[non_exhaustive]
    Ring {
        /// The channel that rings.
        to: String,
        /// The queue that calls it, if it is an agent.
        queue: Option<String>,
        /// The name of the agent in the queue, or its interface if it has none.
        member_name: Option<String>,
        /// What was called, such as `5550100@provider` for `PJSIP/5550100@provider`.
        dial_string: Option<String>,
        /// How it ended. `None` while it rings, or if it is not known.
        status: Option<RingStatus>,
    },
    /// Is connected to other channels.
    #[non_exhaustive]
    Talk {
        /// The unique ID of the bridge.
        bridge_uniqueid: String,
        /// The channels of this call that were in it. The ones of other calls, as in a
        /// conference, are not here.
        participants: Vec<Participant>,
    },
    /// Put the other side on hold.
    #[non_exhaustive]
    Hold {},
    /// Transferred the call.
    #[non_exhaustive]
    Transfer {
        /// Whether it talked to the target before.
        is_attended: bool,
        /// The context of the target. An attended one does not have it.
        context: Option<String>,
        /// The extension of the target. An attended one does not have it.
        extension: Option<String>,
        /// The channel that was transferred.
        transferee: Option<String>,
        /// The channel of the target. A blind one does not have it.
        target: Option<String>,
        /// `Success`, or why it failed. A blind one succeeds also if the target does not exist,
        /// and the call ends then.
        result: Option<String>,
    },
    /// Answered the call of another channel.
    #[non_exhaustive]
    Pickup {
        /// The channel that was ringing.
        target: Option<String>,
    },
    /// Is recorded.
    #[non_exhaustive]
    Recording {},
    /// Is heard by a supervisor.
    #[non_exhaustive]
    Spied {
        /// The channel of the supervisor, which is in another call.
        by: String,
    },
    /// The dialplan sent an event with `UserEvent`, to tell what the server does not, such as
    /// the option of a menu. The call keeps the fields, so do not put passwords there.
    #[non_exhaustive]
    UserEvent {
        /// The name of the event.
        name: String,
        /// The names and the values that the dialplan chose. See
        /// [`UserEvent::fields`](crate::events::UserEvent::fields).
        fields: Vec<(String, String)>,
    },
}

/// A channel in an [`Activity::Talk`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Participant {
    /// The channel.
    pub uniqueid: String,
    /// When it could start to talk.
    pub entered: SystemTime,
    /// When it left. `None` if it is there, or if it is not known.
    pub left: Option<SystemTime>,
}

/// How an [`Activity::Ring`] ended.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RingStatus {
    /// It answered.
    Answered,
    /// It refused the call because it is busy.
    Busy,
    /// It did not answer in time.
    NoAnswer,
    /// The call to it ended before: another one answered, or the caller hung up.
    Cancelled,
    /// The call could not go through, such as in a trunk without free lines.
    Congestion,
    /// It could not be called, for example because it is not registered.
    Unavailable,
    /// Another one, as the server says it.
    Other(String),
}

impl RingStatus {
    /// From the `DialStatus` of the server.
    pub(super) fn from_text(text: &str) -> Self {
        match text {
            "ANSWER" => Self::Answered,
            "BUSY" => Self::Busy,
            "NOANSWER" => Self::NoAnswer,
            "CANCEL" => Self::Cancelled,
            "CONGESTION" => Self::Congestion,
            "CHANUNAVAIL" => Self::Unavailable,
            other => Self::Other(other.to_string()),
        }
    }
}

/// How the wait in a queue ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum QueueOutcome {
    /// An agent answered.
    Answered,
    /// The caller hung up, or was hung up.
    Abandoned,
    /// The caller went on in the dialplan: by the timeout of the queue, because it had no
    /// agents, or by a key.
    Left,
}

impl Call {
    /// The channel that started the call.
    pub fn caller(&self) -> Option<&CallChannel> {
        self.channels.first()
    }

    /// A channel, by its `uniqueid`.
    pub fn channel(&self, uniqueid: &str) -> Option<&CallChannel> {
        self.channels
            .iter()
            .find(|channel| channel.uniqueid == uniqueid)
    }

    /// `None` without the trunks: see [`Live::trunks`](super::Live::trunks).
    pub fn direction(&self) -> Option<Direction> {
        let mut channels = self.channels.iter();
        let first = channels.find(|channel| channel.kind != ChannelKind::Local)?;
        let is_trunk = |channel: &CallChannel| channel.kind == ChannelKind::Trunk;
        // The server calls first, for example with `Originate`.
        let is_called = self
            .steps
            .iter()
            .any(|step| step.is_ring_to(&first.uniqueid));
        let direction = match self.channels.iter().any(is_trunk) {
            true if is_trunk(first) && !is_called => Direction::Inbound,
            true => Direction::Outbound,
            false => Direction::Internal,
        };
        self.has_trunks.then_some(direction)
    }

    /// How long it waited in queues. While it waits, this does not have the current wait: add the
    /// time since [`Step::started`].
    pub fn waited(&self) -> Duration {
        self.time(|activity| matches!(activity, Activity::Queue { .. }))
    }

    /// How long someone talked, which includes the time on hold. While someone talks, this does
    /// not have the current talk.
    pub fn talked(&self) -> Duration {
        self.time(|activity| matches!(activity, Activity::Talk { .. }))
    }

    /// The time with one of these steps or more. Those that go on do not count.
    fn time(&self, is_counted: impl Fn(&Activity) -> bool) -> Duration {
        let steps = self.steps.iter().filter(|step| is_counted(&step.activity));
        let mut total = Duration::ZERO;
        let mut counted_until = SystemTime::UNIX_EPOCH;
        for step in steps {
            let started = step.started.max(counted_until);
            if let Some(ended) = step.ended.filter(|ended| *ended > started) {
                total += ended.duration_since(started).unwrap_or_default();
                counted_until = ended;
            }
        }
        total
    }
}

impl Step {
    pub(super) fn is_ring_to(&self, uniqueid: &str) -> bool {
        matches!(&self.activity, Activity::Ring { to, .. } if to == uniqueid)
    }

    pub(super) fn is_talk_of(&self, of: &str) -> bool {
        matches!(&self.activity, Activity::Talk { bridge_uniqueid, .. } if bridge_uniqueid == of)
    }

    pub(super) fn is_menu_of(&self, channel: &str) -> bool {
        self.uniqueid == channel && matches!(self.activity, Activity::Menu { .. })
    }

    /// The first status is the one that counts: an agent that did not answer in time also gets
    /// a `CANCEL`.
    pub(super) fn stop_ringing(&mut self, now: Option<RingStatus>, at: SystemTime) {
        self.ended = self.ended.or(Some(at));
        if let Activity::Ring { status, .. } = &mut self.activity {
            if status.is_none() {
                *status = now;
            }
        }
    }
}
