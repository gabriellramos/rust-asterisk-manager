//! What happens to each call.

use super::state::Ended;
use super::Change;
use crate::events::{Bridge, Channel, ChannelHangup, CoreShowChannel, Event, Newexten, Rename};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, SystemTime};
use tokio::time::Instant;

/// How long to wait for the last events of a call, which can come after its last `Hangup`.
const GRACE: Duration = Duration::from_secs(1);

/// The most steps, and the most channels, of a call. A queue can ring its agents for hours.
const LIMIT: usize = 1_000;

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
    /// How many steps were left out, because it had too many: first the oldest agents that did
    /// not answer.
    pub omitted: usize,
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
    /// The Q.850 cause of its end. 16 is a normal end, 17 busy, and 19 no answer.
    pub cause: Option<u32>,
}

/// What a channel of a [`Call`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ChannelKind {
    /// Of a device of the server.
    Phone,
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
    /// The `uniqueid` of the channel that does it.
    pub channel: String,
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
        /// What the caller pressed.
        digits: String,
        /// The extension where the call went in the same context: the option, `i` for a wrong
        /// one, or `t` for none. `None` if it went to another context or ended.
        choice: Option<String>,
    },
    /// Waits in a queue.
    #[non_exhaustive]
    Queue {
        /// The name of the queue.
        name: String,
        /// How it ended. `None` while it waits, or if it is not known.
        outcome: Option<QueueOutcome>,
    },
    /// Calls another channel, which rings.
    #[non_exhaustive]
    Ring {
        /// The channel that rings.
        to: String,
        /// The queue that calls it, if it is an agent.
        queue: Option<String>,
        /// The name of the agent in the queue.
        member: Option<String>,
        /// Such as `ANSWER`, `BUSY`, `NOANSWER`, `CANCEL`, `CONGESTION` or `CHANUNAVAIL`.
        /// An agent has `CANCEL` if another one answered.
        result: Option<String>,
    },
    /// Two channels or more are connected.
    #[non_exhaustive]
    Talk {
        /// The ID of the bridge.
        bridge: String,
        /// Every channel that was in it.
        channels: Vec<String>,
    },
    /// Put the other side on hold.
    Hold,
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
    Recording,
    /// Is heard by a supervisor.
    #[non_exhaustive]
    Spied {
        /// The channel of the supervisor, which is in another call.
        by: String,
    },
}

/// How the wait in a queue ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum QueueOutcome {
    /// An agent answered.
    Answered,
    /// The caller hung up.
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

    /// Needs the trunks: see [`Live::trunks`](super::Live::trunks).
    pub fn direction(&self) -> Direction {
        let mut channels = self.channels.iter();
        let first = channels.find(|channel| channel.kind != ChannelKind::Local);
        let mut trunks = first.into_iter().chain(channels);
        let is_called = |uniqueid: &str| {
            let mut steps = self.steps.iter();
            steps.any(|step| matches!(&step.activity, Activity::Ring { to, .. } if to == uniqueid))
        };
        match first {
            Some(first) if first.kind == ChannelKind::Trunk && !is_called(&first.uniqueid) => {
                Direction::Inbound
            }
            _ if trunks.any(|channel| channel.kind == ChannelKind::Trunk) => Direction::Outbound,
            _ => Direction::Internal,
        }
    }

    /// How long it waited in queues, until the end of the call or of what is known.
    pub fn waited(&self) -> Duration {
        self.time(|activity| matches!(activity, Activity::Queue { .. }))
    }

    /// How long someone talked, which includes the time on hold.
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

/// Where the last wait in a queue of a channel is.
#[derive(Debug, Default)]
struct Wait {
    /// The step of the dialplan that runs the queue.
    place: (Option<String>, Option<String>, Option<i32>),
    is_abandoned: bool,
    has_gone_on: bool,
}

#[derive(Debug)]
struct Tracked {
    call: Call,
    has_loss: bool,
    /// The channels whose creation was not seen.
    without_start: HashSet<String>,
    /// The channels that do not exist, and whose end was not seen.
    gone: HashSet<String>,
    /// The channels that were left out.
    dropped: Vec<String>,
    waits: HashMap<String, Wait>,
    /// When it was over, plus [`GRACE`].
    finish_at: Option<Instant>,
}

/// Follows the calls of a server.
///
/// The server has no order between the events of different parts, such as the queues, the
/// bridges and the channels. So each event completes what is known, and the first one wins.
#[derive(Debug, Default)]
pub(super) struct Tracer {
    calls: HashMap<String, Tracked>,
    /// The call of each channel.
    call_of: HashMap<String, String>,
    /// The channels in each bridge.
    bridges: HashMap<String, Vec<String>>,
    trunks: Vec<String>,
    /// The calls that were joined to another one by the last event.
    joined: Vec<String>,
    /// The channels of the calls that finished.
    ended: Ended,
    /// When to finish each call, in order. It may go on again before.
    to_finish: VecDeque<(Instant, String)>,
}

impl Tracer {
    pub(super) fn add_trunks(&mut self, trunks: impl IntoIterator<Item = String>) {
        self.trunks.extend(trunks);
    }

    pub(super) fn calls(&self) -> impl Iterator<Item = &Call> {
        self.calls.values().map(|tracked| &tracked.call)
    }

    pub(super) fn call(&self, id: &str) -> Option<&Call> {
        self.calls.get(id).map(|tracked| &tracked.call)
    }

    /// Events were lost.
    pub(super) fn lose(&mut self) {
        // The next answer of the server has the bridge of each channel.
        self.bridges.clear();
        for tracked in self.calls.values_mut() {
            tracked.has_loss = true;
            tracked.call.is_complete = false;
        }
    }

    /// Ends the channels that do not exist anymore, whose end was lost.
    pub(super) fn retain(&mut self, exists: impl Fn(&str) -> bool) {
        let mut over = Vec::new();
        for (id, tracked) in &mut self.calls {
            let channels = tracked.call.channels.iter();
            let gone = channels.filter(|channel| channel.ended.is_none());
            let gone = gone.filter(|channel| !exists(&channel.uniqueid));
            let count = tracked.gone.len();
            tracked
                .gone
                .extend(gone.map(|channel| channel.uniqueid.clone()));
            if tracked.gone.len() > count {
                tracked.has_loss = true;
                tracked.call.is_complete = false;
                over.push(id.clone());
            }
            for step in &mut tracked.call.steps {
                if let Activity::Talk { bridge, .. } = &step.activity {
                    let count = self.bridges.get(bridge).map_or(0, Vec::len);
                    if tracked.has_loss && step.ended.is_none() && count < 2 {
                        step.ended = Some(SystemTime::now());
                    }
                }
            }
        }
        for id in over {
            self.check_end(&id);
        }
    }

    /// When to call [`finish`](Self::finish).
    pub(super) fn finish_at(&self) -> Option<Instant> {
        self.to_finish.front().map(|(at, _)| *at)
    }

    /// The calls that ended a moment ago.
    pub(super) fn finish(&mut self) -> Vec<Call> {
        let now = Instant::now();
        let mut finished = Vec::new();
        while self.finish_at().is_some_and(|at| at <= now) {
            let Some((at, id)) = self.to_finish.pop_front() else {
                break;
            };
            let is_over = |tracked: &Tracked| tracked.finish_at == Some(at);
            if !self.calls.get(&id).is_some_and(is_over) {
                continue;
            }
            if let Some(mut tracked) = self.calls.remove(&id) {
                for channel in &tracked.call.channels {
                    self.call_of.remove(&channel.uniqueid);
                    self.ended.add(channel.uniqueid.clone());
                }
                tracked.finish();
                finished.push(tracked.call);
            }
        }
        finished
    }

    pub(super) fn apply(&mut self, event: &Event, at: SystemTime, changes: &mut VecDeque<Change>) {
        let id = match event {
            Event::Newchannel(event) => self.create(&event.channel, at),
            Event::Newstate(event) if event.channel.state == Some(6) => {
                self.change(&event.channel, at, |tracked, uniqueid| {
                    let answered = &mut tracked.channel(uniqueid)?.answered;
                    answered.is_none().then(|| *answered = Some(at))
                })
            }
            Event::CoreShowChannel(show) => self.show(show, at),
            Event::Rename(event) => self.rename(event),
            Event::Hangup(event) => self.hang_up(event, at),
            Event::Newexten(step) => self.change(&step.channel, at, |tracked, _| {
                tracked.follow_dialplan(step, at)
            }),
            Event::DTMFEnd(key) if key.direction.as_deref() == Some("Received") => {
                self.change(&key.channel, at, |tracked, uniqueid| {
                    let digit = key.digit.as_deref()?;
                    let step = tracked.open(|step| {
                        step.channel == uniqueid && matches!(step.activity, Activity::Menu { .. })
                    })?;
                    if let Activity::Menu { digits, .. } = &mut step.activity {
                        digits.push_str(digit);
                    }
                    Some(())
                })
            }
            Event::DialBegin(dial) => {
                self.ring(dial.caller.as_ref(), &dial.destination, at, |_| {})
            }
            Event::DialEnd(dial) => {
                let status = dial.status.as_deref();
                self.ring(dial.caller.as_ref(), &dial.destination, at, |step| {
                    step.stop_ringing(status, at);
                })
            }
            Event::AgentCalled(call) => {
                let channels = (&call.caller, &call.agent);
                self.ring_agent(channels, &call.queue, &call.member_name, at, None)
            }
            Event::AgentRingNoAnswer(call) => {
                let (channels, status) = ((&call.caller, &call.agent), Some("NOANSWER"));
                self.ring_agent(channels, &call.queue, &call.member_name, at, status)
            }
            Event::AgentConnect(call) => {
                let (channels, status) = ((&call.caller, &call.agent), Some("ANSWER"));
                let id = self.ring_agent(channels, &call.queue, &call.member_name, at, status);
                let answer = |tracked: &mut Tracked, uniqueid: &str| {
                    let step = tracked.last_queue(uniqueid)?;
                    if let Activity::Queue { outcome, .. } = &mut step.activity {
                        *outcome = Some(QueueOutcome::Answered);
                    }
                    Some(())
                };
                let caller = call.caller.as_ref();
                caller
                    .and_then(|caller| self.change(caller, at, answer))
                    .or(id)
            }
            Event::QueueCallerJoin(join) => self.change(&join.caller, at, |tracked, uniqueid| {
                tracked.close_menu(uniqueid, None, at);
                let wait = Wait {
                    place: place(&join.caller),
                    ..Wait::default()
                };
                tracked.waits.insert(uniqueid.to_string(), wait);
                let (name, outcome) = (join.queue.clone(), None);
                tracked.start(uniqueid, Activity::Queue { name, outcome }, at)
            }),
            Event::QueueCallerLeave(leave) => {
                self.change(&leave.caller, at, |tracked, uniqueid| {
                    let step = tracked.last_queue(uniqueid)?;
                    step.ended = step.ended.or(Some(at));
                    tracked.settle(uniqueid);
                    Some(())
                })
            }
            Event::QueueCallerAbandon(abandon) => {
                self.change(&abandon.caller, at, |tracked, uniqueid| {
                    tracked.waits.get_mut(uniqueid)?.is_abandoned = true;
                    tracked.settle(uniqueid)
                })
            }
            Event::BridgeEnter(event) => self.enter(&event.bridge, &event.channel, at),
            Event::BridgeLeave(event) => self.leave(&event.bridge.uniqueid, &event.channel, at),
            Event::Hold(event) => self.change(&event.channel, at, |tracked, uniqueid| {
                tracked.start(uniqueid, Activity::Hold, at)
            }),
            Event::Unhold(event) => self.stop(&event.channel, at, |activity| {
                matches!(activity, Activity::Hold)
            }),
            Event::MixMonitorStart(event) => {
                self.change(&event.channel, at, |tracked, uniqueid| {
                    tracked.start(uniqueid, Activity::Recording, at)
                })
            }
            Event::MixMonitorStop(event) => self.stop(&event.channel, at, |activity| {
                matches!(activity, Activity::Recording)
            }),
            Event::ChanSpyStart(spy) => {
                let by = spy.spyer.uniqueid.clone();
                let start = |tracked: &mut Tracked, uniqueid: &str| {
                    tracked.start(uniqueid, Activity::Spied { by }, at)
                };
                spy.spyee
                    .as_ref()
                    .and_then(|spyee| self.change(spyee, at, start))
            }
            Event::ChanSpyStop(spy) => {
                let spyer = &spy.spyer.uniqueid;
                spy.spyee.as_ref().and_then(|spyee| {
                    self.stop(
                        spyee,
                        at,
                        |activity| matches!(activity, Activity::Spied { by } if by == spyer),
                    )
                })
            }
            Event::Pickup(pickup) => self.change(&pickup.channel, at, |tracked, uniqueid| {
                let target = pickup.target.as_ref().map(|target| target.uniqueid.clone());
                tracked.happen(uniqueid, Activity::Pickup { target }, at)
            }),
            Event::BlindTransfer(transfer) => {
                let transferee = transfer.transferee.as_ref();
                let activity = Activity::Transfer {
                    is_attended: false,
                    context: transfer.context.clone(),
                    extension: transfer.extension.clone(),
                    transferee: transferee.map(|channel| channel.uniqueid.clone()),
                    target: None,
                    result: transfer.result.clone(),
                };
                self.change(&transfer.transferer, at, |tracked, uniqueid| {
                    tracked.transfer(uniqueid, activity, at)
                })
            }
            Event::AttendedTransfer(transfer) => {
                let uniqueid = |channel: &Option<Channel>| Some(channel.as_ref()?.uniqueid.clone());
                let activity = Activity::Transfer {
                    is_attended: true,
                    context: None,
                    extension: None,
                    transferee: uniqueid(&transfer.transferee),
                    target: uniqueid(&transfer.target),
                    result: transfer.result.clone(),
                };
                self.change(&transfer.original_transferer, at, |tracked, uniqueid| {
                    tracked.transfer(uniqueid, activity, at)
                })
            }
            _ => None,
        };
        let Some(id) = id else {
            return;
        };
        let dropped = self
            .calls
            .get_mut(&id)
            .map(|tracked| std::mem::take(&mut tracked.dropped));
        for uniqueid in dropped.unwrap_or_default() {
            self.call_of.remove(&uniqueid);
            self.ended.add(uniqueid);
        }
        let ids = self.joined.drain(..).chain([id]);
        changes.extend(ids.map(|id| Change::Call { id }));
    }

    /// Changes the call of a channel. Returns its ID if it is not the same after that:
    /// `change` returns `None` if it did nothing.
    fn change(
        &mut self,
        channel: &Channel,
        at: SystemTime,
        change: impl FnOnce(&mut Tracked, &str) -> Option<()>,
    ) -> Option<String> {
        let (id, is_new) = self.find(channel, at)?;
        let has_changed = change(self.calls.get_mut(&id)?, &channel.uniqueid).is_some();
        (is_new || has_changed).then_some(id)
    }

    /// The call of a channel, and whether the channel is new. `None` if its call finished.
    fn find(&mut self, channel: &Channel, at: SystemTime) -> Option<(String, bool)> {
        let uniqueid = &channel.uniqueid;
        let linkedid = channel.linkedid.as_ref().unwrap_or(uniqueid);
        let linked = self.call_of.get(linkedid);
        let linked = linked
            .or_else(|| Some(self.calls.get_key_value(linkedid)?.0))
            .cloned();
        if let Some(id) = self.call_of.get(uniqueid).cloned() {
            let id = match linked {
                Some(linked) => self.join(id, linked),
                None => id,
            };
            self.calls.get_mut(&id)?.describe(channel);
            return Some((id, false));
        }
        if self.ended.contains(uniqueid) {
            return None;
        }
        let id = linked.unwrap_or_else(|| linkedid.clone());
        let tracked = self
            .calls
            .entry(id.clone())
            .or_insert_with(|| Tracked::new(&id, at));
        let kind = kind(&channel.name, &self.trunks);
        tracked.add(CallChannel {
            uniqueid: uniqueid.clone(),
            name: channel.name.clone(),
            kind,
            caller_id_number: channel.caller_id_number.clone(),
            caller_id_name: channel.caller_id_name.clone(),
            extension: channel.extension.clone(),
            tenant_id: channel.tenant_id.clone(),
            started: at,
            answered: None,
            ended: None,
            cause: None,
        });
        self.call_of.insert(uniqueid.clone(), id.clone());
        Some((id, true))
    }

    /// Joins two calls to the one that started before. Returns its ID.
    fn join(&mut self, one: String, other: String) -> String {
        if one == other {
            return one;
        }
        let started = |id: &str| self.call(id).map(|call| call.started);
        let (to, from) = match started(&one) <= started(&other) {
            true => (one, other),
            false => (other, one),
        };
        let Some(joined) = self.calls.remove(&from) else {
            return to;
        };
        for channel in &joined.call.channels {
            self.call_of.insert(channel.uniqueid.clone(), to.clone());
        }
        if let Some(tracked) = self.calls.get_mut(&to) {
            tracked.join(joined);
        }
        self.check_end(&to);
        self.joined.push(from);
        to
    }

    fn create(&mut self, channel: &Channel, at: SystemTime) -> Option<String> {
        // The application can choose the ID, and use it again.
        self.ended.remove(&channel.uniqueid);
        self.change(channel, at, |tracked, uniqueid| {
            let was_missing = tracked.without_start.remove(uniqueid);
            tracked.check_complete();
            was_missing.then_some(())
        })
    }

    /// It started before the connection, or before a loss.
    fn show(&mut self, show: &CoreShowChannel, at: SystemTime) -> Option<String> {
        let id = self.change(&show.channel, at, |tracked, uniqueid| {
            if !tracked.without_start.contains(uniqueid) {
                return None;
            }
            let started = at.checked_sub(show.duration?)?;
            let channel = tracked.channel(uniqueid)?;
            channel.started = channel.started.min(started);
            tracked.call.started = tracked.call.started.min(started);
            Some(())
        });
        let Some(bridge) = &show.bridge_uniqueid else {
            return id;
        };
        self.enter_bridge(bridge, &show.channel, at).or(id)
    }

    fn rename(&mut self, event: &Rename) -> Option<String> {
        let id = self.call_of.get(&event.uniqueid)?;
        let channel = self.calls.get_mut(id)?.channel(&event.uniqueid)?;
        channel.name.clone_from(&event.new_name);
        channel.kind = kind(&event.new_name, &self.trunks);
        Some(id.clone())
    }

    fn hang_up(&mut self, event: &ChannelHangup, at: SystemTime) -> Option<String> {
        let mut bridges = Vec::new();
        let id = self.change(&event.channel, at, |tracked, uniqueid| {
            let channel = tracked.channel(uniqueid)?;
            channel.ended = channel.ended.or(Some(at));
            channel.cause = channel.cause.or(event.cause);
            tracked.gone.remove(uniqueid);
            bridges = tracked.close_steps_of(uniqueid, at);
            Some(())
        })?;
        for bridge in bridges {
            self.leave(&bridge, &event.channel, at);
        }
        self.check_end(&id);
        Some(id)
    }

    /// Finishes a call a moment after its last channel ended.
    fn check_end(&mut self, id: &str) {
        let Some(tracked) = self.calls.get_mut(id) else {
            return;
        };
        let mut channels = tracked.call.channels.iter();
        let gone = &tracked.gone;
        if channels.all(|channel| channel.ended.is_some() || gone.contains(&channel.uniqueid)) {
            let at = Instant::now() + GRACE;
            tracked.finish_at = Some(at);
            self.to_finish.push_back((at, id.to_string()));
        }
    }

    /// Changes the last call to a channel, or adds it.
    fn ring(
        &mut self,
        caller: Option<&Channel>,
        to: &Channel,
        at: SystemTime,
        change: impl FnOnce(&mut Step),
    ) -> Option<String> {
        let destination = self.find(to, at).map(|(id, _)| id);
        // `Originate` calls without a caller.
        let caller = caller.unwrap_or(to);
        let id = self.change(caller, at, |tracked, uniqueid| {
            let is_to = |step: &Step| matches!(&step.activity, Activity::Ring { to: id, .. } if *id == to.uniqueid);
            tracked.close_menu(uniqueid, None, at);
            if !tracked.call.steps.iter().any(is_to) {
                let activity = Activity::Ring {
                    to: to.uniqueid.clone(),
                    queue: None,
                    member: None,
                    result: None,
                };
                tracked.start(uniqueid, activity, at);
            }
            change(tracked.call.steps.iter_mut().rev().find(|step| is_to(step))?);
            Some(())
        });
        id.or(destination)
    }

    fn ring_agent(
        &mut self,
        agent: (&Option<Channel>, &Option<Channel>),
        queue: &str,
        name: &Option<String>,
        at: SystemTime,
        status: Option<&str>,
    ) -> Option<String> {
        let (caller, agent) = (agent.0.as_ref(), agent.1.as_ref()?);
        self.ring(caller, agent, at, |step| {
            if let Activity::Ring {
                queue: of, member, ..
            } = &mut step.activity
            {
                *of = Some(queue.to_string());
                member.clone_from(name);
            }
            if status.is_some() {
                step.stop_ringing(status, at);
            }
        })
    }

    fn stop(
        &mut self,
        channel: &Channel,
        at: SystemTime,
        is_it: impl Fn(&Activity) -> bool,
    ) -> Option<String> {
        self.change(channel, at, |tracked, uniqueid| {
            let is_it = |step: &Step| step.channel == uniqueid && is_it(&step.activity);
            tracked.open(is_it)?.ended = Some(at);
            Some(())
        })
    }

    fn enter(&mut self, bridge: &Bridge, channel: &Channel, at: SystemTime) -> Option<String> {
        // It only has channels that wait, such as the parked ones.
        if bridge.bridge_type.as_deref() == Some("holding") {
            return self.change(channel, at, |_, _| None);
        }
        self.enter_bridge(&bridge.uniqueid, channel, at)
    }

    fn enter_bridge(&mut self, bridge: &str, channel: &Channel, at: SystemTime) -> Option<String> {
        let (mut id, is_new) = self.find(channel, at)?;
        let inside = self.bridges.entry(bridge.to_string()).or_default();
        if !inside.contains(&channel.uniqueid) {
            inside.push(channel.uniqueid.clone());
        }
        let inside = inside.clone();
        for other in &inside {
            if let Some(other) = self.call_of.get(other).cloned() {
                id = self.join(id, other);
            }
        }
        if inside.len() < 2 {
            return is_new.then_some(id);
        }
        let tracked = self.calls.get_mut(&id)?;
        let is_it = |step: &Step| matches!(&step.activity, Activity::Talk { bridge: of, .. } if of == bridge);
        if let Some(step) = tracked.open(is_it) {
            if let Activity::Talk { channels, .. } = &mut step.activity {
                if channels.contains(&channel.uniqueid) {
                    return is_new.then_some(id);
                }
                push_limited(channels, channel.uniqueid.clone());
            }
        } else {
            let (bridge, first) = (bridge.to_string(), inside[0].clone());
            let channels = inside;
            tracked.start(&first, Activity::Talk { bridge, channels }, at);
        }
        Some(id)
    }

    fn leave(&mut self, bridge: &str, channel: &Channel, at: SystemTime) -> Option<String> {
        let mut count = 0;
        if let Some(inside) = self.bridges.get_mut(bridge) {
            inside.retain(|uniqueid| *uniqueid != channel.uniqueid);
            count = inside.len();
            if count == 0 {
                self.bridges.remove(bridge);
            }
        }
        self.change(channel, at, |tracked, _| {
            let is_it = |step: &Step| matches!(&step.activity, Activity::Talk { bridge: of, .. } if of == bridge);
            tracked.open(is_it).filter(|_| count < 2)?.ended = Some(at);
            Some(())
        })
    }
}

impl Tracked {
    fn new(id: &str, at: SystemTime) -> Self {
        Self {
            call: Call {
                id: id.to_string(),
                joined: Vec::new(),
                started: at,
                ended: None,
                is_complete: true,
                channels: Vec::new(),
                steps: Vec::new(),
                omitted: 0,
            },
            has_loss: false,
            without_start: HashSet::new(),
            gone: HashSet::new(),
            dropped: Vec::new(),
            waits: HashMap::new(),
            finish_at: None,
        }
    }

    fn check_complete(&mut self) {
        self.call.is_complete = !self.has_loss && self.without_start.is_empty();
    }

    /// Adds a channel. Its creation is not seen, until [`Tracer::create`] says so.
    fn add(&mut self, channel: CallChannel) {
        self.finish_at = None;
        self.without_start.insert(channel.uniqueid.clone());
        self.check_complete();
        self.call.channels.push(channel);
        if self.call.channels.len() > LIMIT {
            let mut channels = self.call.channels.iter().skip(1);
            if let Some(index) = channels.position(|channel| channel.ended.is_some()) {
                let dropped = self.call.channels.remove(index + 1);
                self.dropped.push(dropped.uniqueid);
            }
        }
    }

    fn channel(&mut self, uniqueid: &str) -> Option<&mut CallChannel> {
        // The last ones are the ones that change.
        let mut channels = self.call.channels.iter_mut().rev();
        channels.find(|channel| channel.uniqueid == uniqueid)
    }

    /// The server tells some of these after the creation.
    fn describe(&mut self, now: &Channel) {
        let Some(channel) = self.channel(&now.uniqueid) else {
            return;
        };
        let complete = |known: &mut Option<String>, now: &Option<String>| {
            if known.is_none() {
                known.clone_from(now);
            }
        };
        complete(&mut channel.caller_id_number, &now.caller_id_number);
        complete(&mut channel.caller_id_name, &now.caller_id_name);
        complete(&mut channel.extension, &now.extension);
        complete(&mut channel.tenant_id, &now.tenant_id);
    }

    fn join(&mut self, other: Self) {
        push_limited(&mut self.call.joined, other.call.id);
        for id in other.call.joined {
            push_limited(&mut self.call.joined, id);
        }
        self.call.channels.extend(other.call.channels);
        self.call.channels.sort_by_key(|channel| channel.started);
        self.call.steps.extend(other.call.steps);
        self.call.steps.sort_by_key(|step| step.started);
        self.call.omitted += other.call.omitted;
        self.has_loss |= other.has_loss;
        self.without_start.extend(other.without_start);
        self.gone.extend(other.gone);
        self.dropped.extend(other.dropped);
        self.waits.extend(other.waits);
        self.finish_at = None;
        self.check_complete();
    }

    fn start(&mut self, channel: &str, activity: Activity, at: SystemTime) -> Option<()> {
        self.call.steps.push(Step {
            started: at,
            ended: None,
            channel: channel.to_string(),
            activity,
        });
        if self.call.steps.len() > LIMIT {
            let is_unanswered = |step: &Step| match &step.activity {
                Activity::Ring { result, .. } => {
                    step.ended.is_some() && result.as_deref() != Some("ANSWER")
                }
                _ => false,
            };
            let mut steps = self.call.steps.iter();
            let index = steps.position(is_unanswered);
            let index = index.or_else(|| {
                let mut steps = self.call.steps.iter();
                steps.position(|step| step.ended.is_some())
            });
            self.call.steps.remove(index.unwrap_or_default());
            self.call.omitted += 1;
        }
        Some(())
    }

    /// Something that does not take time.
    fn happen(&mut self, channel: &str, activity: Activity, at: SystemTime) -> Option<()> {
        self.start(channel, activity, at)?;
        self.call.steps.last_mut()?.ended = Some(at);
        Some(())
    }

    /// It can come after what it causes. But who transfers does it before leaving the bridge.
    fn transfer(&mut self, channel: &str, activity: Activity, at: SystemTime) -> Option<()> {
        let mut steps = self.call.steps.iter().rev();
        let last = steps.find(|step| match &step.activity {
            Activity::Talk { channels, .. } => channels.iter().any(|inside| inside == channel),
            _ => false,
        });
        let at = last
            .and_then(|step| step.ended)
            .map_or(at, |ended| ended.min(at));
        self.happen(channel, activity, at)?;
        self.call.steps.sort_by_key(|step| step.started);
        Some(())
    }

    /// The last step like this that goes on.
    fn open(&mut self, is_it: impl Fn(&Step) -> bool) -> Option<&mut Step> {
        let mut steps = self.call.steps.iter_mut().rev();
        steps.find(|step| step.ended.is_none() && is_it(step))
    }

    fn close_menu(&mut self, channel: &str, chosen: Option<&str>, at: SystemTime) -> Option<()> {
        let is_menu =
            |step: &Step| step.channel == channel && matches!(step.activity, Activity::Menu { .. });
        let step = self.open(is_menu)?;
        step.ended = Some(at);
        if let Activity::Menu { choice, .. } = &mut step.activity {
            *choice = chosen.map(str::to_string);
        }
        Some(())
    }

    /// The end of a channel. Returns the bridges where it was.
    fn close_steps_of(&mut self, channel: &str, at: SystemTime) -> Vec<String> {
        let mut bridges = Vec::new();
        let steps = self.call.steps.iter_mut();
        for step in steps.filter(|step| step.ended.is_none()) {
            match &step.activity {
                Activity::Talk { bridge, channels } => {
                    if channels.iter().any(|uniqueid| uniqueid == channel) {
                        bridges.push(bridge.clone());
                    }
                }
                Activity::Ring { to, .. } if to == channel => step.ended = Some(at),
                _ if step.channel == channel => step.ended = Some(at),
                _ => {}
            }
        }
        bridges
    }

    fn last_queue(&mut self, channel: &str) -> Option<&mut Step> {
        let mut steps = self.call.steps.iter_mut().rev();
        steps
            .find(|step| step.channel == channel && matches!(step.activity, Activity::Queue { .. }))
    }

    /// Decides between who gave up and who went on in the dialplan. The server says that both
    /// gave up.
    fn settle(&mut self, channel: &str) -> Option<()> {
        let wait = self.waits.get(channel)?;
        let (is_abandoned, has_gone_on) = (wait.is_abandoned, wait.has_gone_on);
        let step = self.last_queue(channel)?;
        let is_over = step.ended.is_some();
        let Activity::Queue { outcome, .. } = &mut step.activity else {
            return None;
        };
        let now = match outcome {
            Some(QueueOutcome::Answered) => return None,
            _ if has_gone_on && (is_over || is_abandoned) => Some(QueueOutcome::Left),
            _ if is_abandoned => Some(QueueOutcome::Abandoned),
            _ => return None,
        };
        (*outcome != now).then(|| *outcome = now)
    }

    fn follow_dialplan(&mut self, step: &Newexten, at: SystemTime) -> Option<()> {
        let channel = &step.channel;
        let uniqueid = &channel.uniqueid;
        let mut changed = None;
        // The extension that runs after a channel hung up.
        let is_after = channel.extension.as_deref() == Some("h");
        if let Some(wait) = self.waits.get_mut(uniqueid).filter(|_| !is_after) {
            if wait.place != place(channel) {
                wait.has_gone_on = true;
                changed = self.settle(uniqueid);
            }
        }
        let is_menu = |step: &Step| {
            step.channel == *uniqueid && matches!(step.activity, Activity::Menu { .. })
        };
        let (context, extension) = (channel.context.as_ref()?, channel.extension.as_ref()?);
        if let Some(menu) = self.open(is_menu) {
            if let Activity::Menu {
                context: of,
                extension: from,
                ..
            } = &menu.activity
            {
                if of == context && from == extension {
                    return changed;
                }
                let chosen = (of == context && !is_after).then_some(extension.as_str());
                changed = self.close_menu(uniqueid, chosen, at);
            }
        }
        let application = step.application.as_deref().unwrap_or_default();
        let menus = ["Background", "WaitExten", "Read"];
        if menus
            .iter()
            .any(|menu| menu.eq_ignore_ascii_case(application))
        {
            let activity = Activity::Menu {
                context: context.clone(),
                extension: extension.clone(),
                digits: String::new(),
                choice: None,
            };
            return self.start(uniqueid, activity, at);
        }
        changed
    }

    /// What is known when nothing else comes.
    fn finish(&mut self) {
        if self.gone.is_empty() {
            self.call.ended = self
                .call
                .channels
                .iter()
                .filter_map(|channel| channel.ended)
                .max();
        }
        for step in &mut self.call.steps {
            if let Activity::Queue { outcome, .. } = &mut step.activity {
                // The caller left with a key: the server does not say anything else.
                if outcome.is_none() && step.ended.is_some() && !self.has_loss {
                    *outcome = Some(QueueOutcome::Left);
                }
            }
        }
    }
}

impl Step {
    /// The first result is the one that counts: an agent that did not answer in time also gets
    /// a `CANCEL`.
    fn stop_ringing(&mut self, status: Option<&str>, at: SystemTime) {
        self.ended = self.ended.or(Some(at));
        if let Activity::Ring { result, .. } = &mut self.activity {
            if result.is_none() {
                *result = status.map(str::to_string);
            }
        }
    }
}

fn place(channel: &Channel) -> (Option<String>, Option<String>, Option<i32>) {
    let (context, extension) = (channel.context.clone(), channel.extension.clone());
    (context, extension, channel.priority)
}

fn kind(name: &str, trunks: &[String]) -> ChannelKind {
    // The server adds a dash and a number to the name of the device.
    let device = name.rsplit_once('-').map_or(name, |(device, _)| device);
    match name.starts_with("Local/") {
        true => ChannelKind::Local,
        false if trunks.iter().any(|trunk| trunk == device) => ChannelKind::Trunk,
        false => ChannelKind::Phone,
    }
}

fn push_limited(items: &mut Vec<String>, item: String) {
    if items.len() < LIMIT {
        items.push(item);
    }
}
