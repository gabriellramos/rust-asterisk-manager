//! The state of the queues, in the answer of the `QueueStatus` action, and the agents.

use super::{number, text, Channel};
use crate::AmiMessage;
use std::time::Duration;

/// A percentage with one decimal, as the server sends it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Percentage {
    tenths: u32,
}

impl Percentage {
    fn parse(text: &str) -> Option<Self> {
        let (whole, tenth) = text.split_once('.')?;
        let tenth = tenth.parse().ok().filter(|tenth: &u32| *tenth < 10)?;
        let tenths = whole.parse::<u32>().ok()?.checked_mul(10)?;
        Some(Self {
            tenths: tenths.checked_add(tenth)?,
        })
    }

    /// Such as 83.3.
    pub fn value(self) -> f64 {
        f64::from(self.tenths) / 10.0
    }
}

/// A queue, in the answer of the `QueueStatus` action.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct QueueParams {
    /// The name of the queue.
    pub queue: String,
    /// The most callers that can wait. `None` if there is no limit.
    pub max_callers: Option<u32>,
    /// Such as `ringall` or `leastrecent`.
    pub strategy: Option<String>,
    /// How many callers are waiting.
    pub calls: Option<u32>,
    /// The average wait of the callers.
    pub hold_time: Option<Duration>,
    /// The average time of the calls.
    pub talk_time: Option<Duration>,
    /// How many calls ended after an agent answered.
    pub completed: Option<u32>,
    /// How many callers gave up.
    pub abandoned: Option<u32>,
    /// The wait that a caller should not exceed.
    pub service_level: Option<Duration>,
    /// The percentage of the answered calls that waited less than the service level.
    pub service_level_performance: Option<Percentage>,
    /// The same, but also counts the callers that gave up.
    pub service_level_performance2: Option<Percentage>,
    /// Agents of several queues first take the calls of the one with the highest weight.
    pub weight: Option<i32>,
}

/// The totals of a queue, in the answer of the `QueueSummary` action.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct QueueSummary {
    /// The name of the queue.
    pub queue: String,
    /// How many members have a device that works, also if they are paused or busy.
    pub logged_in: Option<u32>,
    /// How many members have an idle device and are not paused. Some may still be in
    /// their wrap-up time.
    pub available: Option<u32>,
    /// How many callers are waiting.
    pub callers: Option<u32>,
    /// The average wait of the callers.
    pub hold_time: Option<Duration>,
    /// The average time of the calls.
    pub talk_time: Option<Duration>,
    /// How long the first caller has waited.
    pub longest_hold_time: Option<Duration>,
}

/// A caller that is waiting, in the answer of the `QueueStatus` action.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct QueueEntry {
    /// The name of the queue.
    pub queue: String,
    /// The place of the caller, from 1.
    pub position: Option<u32>,
    /// The name of the channel of the caller.
    pub channel: String,
    /// The ID of the channel of the caller.
    pub uniqueid: String,
    /// The number of the caller.
    pub caller_id_number: Option<String>,
    /// The name of the caller.
    pub caller_id_name: Option<String>,
    /// The number of the other side.
    pub connected_line_number: Option<String>,
    /// The name of the other side.
    pub connected_line_name: Option<String>,
    /// How long the caller has waited.
    pub wait: Option<Duration>,
    /// The callers with a higher priority are answered first.
    pub priority: Option<i32>,
}

/// An agent of `agents.conf` logged in. See
/// [`Event::AgentLogin`](super::Event::AgentLogin).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AgentLogin {
    /// The ID of the agent.
    pub agent: String,
    /// The channel of the agent.
    pub channel: Channel,
}

/// An agent of `agents.conf` logged off. See
/// [`Event::AgentLogoff`](super::Event::AgentLogoff).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AgentLogoff {
    /// The ID of the agent.
    pub agent: String,
    /// The channel of the agent.
    pub channel: Channel,
    /// How long the agent was logged in.
    pub login_duration: Option<Duration>,
}

impl QueueParams {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        let seconds = |name| number(message, name).map(Duration::from_secs);
        let percentage = |name| message.get(name).and_then(Percentage::parse);
        Some(Self {
            queue: text(message, "Queue")?,
            max_callers: number(message, "Max").filter(|max| *max != 0),
            strategy: text(message, "Strategy"),
            calls: number(message, "Calls"),
            hold_time: seconds("Holdtime"),
            talk_time: seconds("TalkTime"),
            completed: number(message, "Completed"),
            abandoned: number(message, "Abandoned"),
            service_level: seconds("ServiceLevel"),
            service_level_performance: percentage("ServicelevelPerf"),
            service_level_performance2: percentage("ServicelevelPerf2"),
            weight: number(message, "Weight"),
        })
    }
}

impl QueueSummary {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        let seconds = |name| number(message, name).map(Duration::from_secs);
        Some(Self {
            queue: text(message, "Queue")?,
            logged_in: number(message, "LoggedIn"),
            available: number(message, "Available"),
            callers: number(message, "Callers"),
            hold_time: seconds("HoldTime"),
            talk_time: seconds("TalkTime"),
            longest_hold_time: seconds("LongestHoldTime"),
        })
    }
}

impl QueueEntry {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        // Only this event has it without `<` and `>`.
        let text_or_unknown = |name| text(message, name).filter(|value| value != "unknown");
        Some(Self {
            queue: text(message, "Queue")?,
            position: number(message, "Position"),
            channel: text(message, "Channel")?,
            uniqueid: text(message, "Uniqueid")?,
            caller_id_number: text_or_unknown("CallerIDNum"),
            caller_id_name: text_or_unknown("CallerIDName"),
            connected_line_number: text_or_unknown("ConnectedLineNum"),
            connected_line_name: text_or_unknown("ConnectedLineName"),
            wait: number(message, "Wait").map(Duration::from_secs),
            priority: number(message, "Priority"),
        })
    }
}

impl AgentLogin {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        Some(Self {
            agent: text(message, "Agent")?,
            channel: Channel::parse(message, "")?,
        })
    }
}

impl AgentLogoff {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        Some(Self {
            agent: text(message, "Agent")?,
            channel: Channel::parse(message, "")?,
            login_duration: number(message, "Logintime").map(Duration::from_secs),
        })
    }
}
