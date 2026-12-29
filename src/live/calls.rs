//! Follows the calls from the events.

use super::call::*;
use super::state::Ended;
use super::Change;
use crate::events::{
    Bridge, Channel, ChannelHangup, ChannelState, CoreShowChannel, Dial, Event, Newexten, Rename,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, SystemTime};
use tokio::time::Instant;

/// How long to wait for the last events of a call, which can come after its last `Hangup`.
const GRACE: Duration = Duration::from_secs(1);

/// The application of an agent that logs in, of `app_agent_pool`.
const LOGIN: &str = "AgentLogin";

/// The most steps, and the most channels, of a call. A queue can ring its agents for hours.
const LIMIT: usize = 1_000;

/// The server says that a channel takes the place of another one in a bridge as if one left and
/// the other entered. The talk goes on if there is less than this between them.
const SWAP: Duration = Duration::from_millis(100);

/// The applications that read a menu. Any other one ends it, so that it does not have the digits
/// of another application, such as the password of a voicemail.
const MENUS: [&str; 3] = ["Background", "WaitExten", "Read"];

/// The applications that can come between a menu and the extension that was chosen.
const BETWEEN: [&str; 11] = [
    "Answer",
    "ExecIf",
    "Goto",
    "GotoIf",
    "GotoIfTime",
    "Log",
    "MSet",
    "NoOp",
    "Playback",
    "Set",
    "Verbose",
];

#[derive(Debug)]
struct Tracked {
    call: Call,
    has_loss: bool,
    /// Whether it is the login of an agent, which takes one call after another. The server gives
    /// all of them the same `linkedid`, but they are not one call.
    is_login: bool,
    /// The channels whose creation was not seen.
    without_start: HashSet<String>,
    /// The channels that do not exist, and whose end was not seen.
    gone: HashSet<String>,
    /// The channels that hung up, or that something asked to end.
    hung_up: HashSet<String>,
    /// The channels whose last menu may still have a choice.
    choosing: HashSet<String>,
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
    /// The call that has each one that was joined.
    joined_to: HashMap<String, String>,
    /// The `linkedid`s of the agents that are logged in, with the call of the login. The server
    /// gives the one of the agent to each caller, or the one of the caller to the agent, who
    /// gives it to the next ones. So they do not say that two callers are one call.
    logins: HashMap<String, String>,
    /// For each one of them, the caller that did something last. It may have it after the login.
    taken_by: HashMap<String, String>,
    /// The channels in each bridge.
    bridges: HashMap<String, Vec<String>>,
    pub(super) trunks: Vec<String>,
    /// The other calls that the last event changed, or joined to another one.
    others: Vec<String>,
    /// The channels of the calls that finished.
    ended: Ended,
    /// The time of the last event.
    now: Option<SystemTime>,
    /// The calls that finished before their time.
    finished: Vec<Call>,
    /// When to finish each call, in order. It may go on again before.
    to_finish: VecDeque<(Instant, String)>,
}

impl Tracer {
    pub(super) fn new(trunks: Vec<String>) -> Self {
        Self {
            trunks,
            ..Self::default()
        }
    }

    pub(super) fn calls(&self) -> impl Iterator<Item = &Call> {
        self.calls.values().map(|tracked| &tracked.call)
    }

    pub(super) fn call(&self, id: &str) -> Option<&Call> {
        self.calls.get(id).map(|tracked| &tracked.call)
    }

    /// A call, also by the ID of one that was joined to it.
    pub(super) fn call_of_id(&self, id: &str) -> Option<&Call> {
        let joined = || self.call(self.joined_to.get(id)?);
        self.call(id).or_else(joined)
    }

    /// How many things it keeps, apart from the last channels that ended.
    #[cfg(test)]
    pub(super) fn size(&self) -> usize {
        let maps = self.call_of.len() + self.joined_to.len() + self.logins.len();
        let calls = self.calls.len() + self.to_finish.len() + self.finished.len();
        maps + calls + self.taken_by.len() + self.bridges.len() + self.others.len()
    }

    /// Events were lost.
    pub(super) fn lose(&mut self) {
        // The next answer of the server has the bridge of each channel.
        self.bridges.clear();
        for tracked in self.calls.values_mut() {
            tracked.lose();
        }
    }

    /// Ends the channels that do not exist anymore, whose end was lost.
    pub(super) fn retain(&mut self, exists: impl Fn(&str) -> bool) {
        let now = self.now.unwrap_or_else(SystemTime::now);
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
                tracked.lose();
                over.push(id.clone());
            }
            if tracked.has_loss {
                let bridges = &self.bridges;
                tracked.close_talks(|bridge| bridges.get(bridge).map_or(0, Vec::len) < 2, now);
            }
        }
        for id in over {
            self.check_end(&id);
        }
    }

    /// Does not wait for the last events of the calls that are over.
    pub(super) fn hurry(&mut self) {
        let now = Instant::now();
        let calls = &mut self.calls;
        self.to_finish
            .retain_mut(|(at, id)| match calls.get_mut(id) {
                Some(tracked) if tracked.finish_at == Some(*at) => {
                    tracked.finish_at = Some(now);
                    *at = now;
                    true
                }
                // The call went on.
                _ => false,
            });
    }

    /// When to call [`finish`](Self::finish).
    pub(super) fn finish_at(&self) -> Option<Instant> {
        if !self.finished.is_empty() {
            return Some(Instant::now());
        }
        self.to_finish.front().map(|(at, _)| *at)
    }

    /// The calls that ended a moment ago.
    pub(super) fn finish(&mut self) -> Vec<Call> {
        let now = Instant::now();
        let mut finished = std::mem::take(&mut self.finished);
        while self.finish_at().is_some_and(|at| at <= now) {
            let Some((at, id)) = self.to_finish.pop_front() else {
                break;
            };
            let is_over = |tracked: &Tracked| tracked.finish_at == Some(at);
            if !self.calls.get(&id).is_some_and(is_over) {
                continue;
            }
            finished.extend(self.take(&id));
        }
        finished
    }

    fn take(&mut self, id: &str) -> Option<Call> {
        let mut tracked = self.calls.remove(id)?;
        for channel in &tracked.call.channels {
            self.call_of.remove(&channel.uniqueid);
            self.ended.add(channel.uniqueid.clone());
        }
        // The end of a talk may not have come.
        for step in &tracked.call.steps {
            if let Activity::Talk {
                bridge_uniqueid: bridge,
                ..
            } = &step.activity
            {
                if let Some(inside) = self.bridges.get_mut(bridge) {
                    inside.retain(|uniqueid| tracked.call.channel(uniqueid).is_none());
                    if inside.is_empty() {
                        self.bridges.remove(bridge);
                    }
                }
            }
        }
        self.joined_to.retain(|_, to| to != id);
        self.taken_by.retain(|_, to| to != id);
        self.logins.retain(|_, to| to != id);
        tracked.finish();
        Some(tracked.call)
    }

    pub(super) fn apply(&mut self, event: &Event, at: SystemTime, changes: &mut VecDeque<Change>) {
        self.now = Some(at);
        let id = match event {
            Event::Newchannel(event) => self.create(&event.channel, at),
            Event::Newstate(event) if event.channel.state == Some(ChannelState::Up.number()) => {
                self.change(&event.channel, at, |tracked, uniqueid| {
                    let answered = &mut tracked.channel(uniqueid)?.answered;
                    answered.is_none().then(|| *answered = Some(at))
                })
            }
            Event::CoreShowChannel(show) => {
                let id = self.show(show, at);
                let login = self.log_in(&show.channel, show.application.as_deref(), at);
                login.or(id)
            }
            Event::AgentLogin(login) => self.log_in(&login.channel, Some(LOGIN), at),
            Event::Rename(event) => self.rename(event),
            Event::Hangup(event) => self.hang_up(event, at),
            Event::HangupRequest(event) | Event::SoftHangupRequest(event) => {
                self.change(&event.channel, at, |tracked, uniqueid| {
                    tracked.hung_up.insert(uniqueid.to_string());
                    None
                })
            }
            Event::Newexten(step) => {
                let id = self.log_in(&step.channel, step.application.as_deref(), at);
                let follow = |tracked: &mut Tracked, _: &str| tracked.follow_dialplan(step, at);
                self.change(&step.channel, at, follow).or(id)
            }
            Event::DTMFEnd(key) if key.direction.as_deref() == Some("Received") => {
                self.change(&key.channel, at, |tracked, uniqueid| {
                    let digit = key.digit.as_deref()?;
                    let step = tracked.open(|step| step.is_menu_of(uniqueid))?;
                    if let Activity::Menu { digits, .. } = &mut step.activity {
                        if digits.len() < LIMIT {
                            digits.push_str(digit);
                        }
                    }
                    Some(())
                })
            }
            Event::DialBegin(dial) | Event::DialEnd(dial) => self.dial(dial, at),
            Event::AgentCalled(call) => {
                let (caller, agent) = (call.caller.as_ref(), call.agent.as_ref());
                self.ring_agent(caller, agent, &call.queue, &call.member_name, at, None)
            }
            Event::AgentRingNoAnswer(call) => {
                let (caller, agent) = (call.caller.as_ref(), call.agent.as_ref());
                let status = Some(RingStatus::NoAnswer);
                self.ring_agent(caller, agent, &call.queue, &call.member_name, at, status)
            }
            Event::AgentConnect(call) => {
                let (caller, agent) = (call.caller.as_ref(), call.agent.as_ref());
                let status = Some(RingStatus::Answered);
                let id = self.ring_agent(caller, agent, &call.queue, &call.member_name, at, status);
                let answer = |tracked: &mut Tracked, uniqueid: &str| {
                    tracked.end_queue(uniqueid, QueueOutcome::Answered)
                };
                caller
                    .and_then(|caller| self.change(caller, at, answer))
                    .or(id)
            }
            Event::QueueCallerJoin(join) => self.change(&join.caller, at, |tracked, uniqueid| {
                tracked.leave_menu(uniqueid, at);
                // Some transfers also ask the channel to end, but it goes on.
                tracked.hung_up.remove(uniqueid);
                let (queue, outcome) = (join.queue.clone(), None);
                tracked.start(uniqueid, Activity::Queue { queue, outcome }, at)
            }),
            Event::QueueCallerLeave(leave) => {
                self.change(&leave.caller, at, |tracked, uniqueid| {
                    let step = tracked.last_queue(uniqueid)?;
                    step.ended = step.ended.or(Some(at));
                    Some(())
                })
            }
            // It also comes when the queue ends the wait. But who gives up hangs up before it.
            Event::QueueCallerAbandon(abandon) => {
                self.change(&abandon.caller, at, |tracked, uniqueid| {
                    let outcome = match tracked.hung_up.contains(uniqueid) {
                        true => QueueOutcome::Abandoned,
                        false => QueueOutcome::Left,
                    };
                    tracked.end_queue(uniqueid, outcome)
                })
            }
            Event::BridgeEnter(event) => self.enter(&event.bridge, &event.channel, at),
            Event::BridgeLeave(event) => self.leave(&event.bridge.uniqueid, &event.channel, at),
            Event::Hold(event) => self.begin(&event.channel, Activity::Hold {}, at),
            Event::Unhold(event) => self.stop(&event.channel, at, |activity| {
                matches!(activity, Activity::Hold {})
            }),
            Event::MixMonitorStart(event) => self.begin(&event.channel, Activity::Recording {}, at),
            Event::MixMonitorStop(event) => self.stop(&event.channel, at, |activity| {
                matches!(activity, Activity::Recording {})
            }),
            Event::ChanSpyStart(spy) => spy.spyee.as_ref().and_then(|spyee| {
                let by = spy.spyer.uniqueid.clone();
                self.begin(spyee, Activity::Spied { by }, at)
            }),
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
            Event::UserEvent(event) => event.channel.as_ref().and_then(|channel| {
                self.change(channel, at, |tracked, uniqueid| {
                    let (name, fields) = (event.name.clone(), event.fields.clone());
                    tracked.happen(uniqueid, Activity::UserEvent { name, fields }, at)
                })
            }),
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
        let ids = self.others.drain(..).chain(id);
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
        let owner = self.call_of.get(linkedid);
        let owner = owner.or_else(|| Some(self.calls.get_key_value(linkedid)?.0));
        let is_shared = self.logins.contains_key(linkedid) || self.taken_by.contains_key(linkedid);
        let owner = owner.or_else(|| self.joined_to.get(linkedid)).cloned();
        if let Some(mut id) = self.call_of.get(uniqueid).cloned() {
            if self.calls.get(&id).is_some_and(|tracked| tracked.is_login) {
                self.logins.insert(linkedid.clone(), id.clone());
            } else if is_shared {
                self.taken_by.insert(linkedid.clone(), id.clone());
            } else if let Some(owner) = owner {
                id = self.join(id, owner);
            }
            self.calls.get_mut(&id)?.describe(channel);
            return Some((id, false));
        }
        if self.ended.contains(uniqueid) {
            return None;
        }
        let linked = self.taken_by.get(linkedid).cloned().or(owner);
        let id = linked.unwrap_or_else(|| linkedid.clone());
        let tracked = self
            .calls
            .entry(id.clone())
            .or_insert_with(|| Tracked::new(&id, at, !self.trunks.is_empty()));
        let kind = kind(&channel.name, &self.trunks);
        let dropped = tracked.add(CallChannel {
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
        if let Some(dropped) = dropped {
            self.call_of.remove(&dropped);
            self.ended.add(dropped);
        }
        self.call_of.insert(uniqueid.clone(), id.clone());
        Some((id, true))
    }

    /// The channel runs this application.
    fn log_in(&mut self, channel: &Channel, runs: Option<&str>, at: SystemTime) -> Option<String> {
        if !runs?.eq_ignore_ascii_case(LOGIN) {
            return None;
        }
        let id = self.change(channel, at, |tracked, _| {
            tracked.is_login = true;
            None
        });
        // Its `linkedid` is shared from now on, and this keeps it.
        self.find(channel, at);
        id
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
        for id in self.joined_to.values_mut().filter(|id| **id == from) {
            id.clone_from(&to);
        }
        self.joined_to.insert(from.clone(), to.clone());
        self.others.push(from);
        to
    }

    fn create(&mut self, channel: &Channel, at: SystemTime) -> Option<String> {
        // The application can choose the ID, and use it again.
        self.ended.remove(&channel.uniqueid);
        if let Some(id) = self.call_of.get(&channel.uniqueid).cloned() {
            let tracked = self.calls.get_mut(&id)?;
            let is_over = tracked.finish_at.is_some();
            let known = tracked.channel(&channel.uniqueid)?;
            if known.ended.is_some() && is_over {
                let call = self.take(&id);
                self.finished.extend(call);
                self.ended.remove(&channel.uniqueid);
            } else if known.ended.is_some() {
                (known.answered, known.ended, known.cause) = (None, None, None);
                return Some(id);
            }
        }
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
        let call = self.call_of.get(&show.channel.uniqueid)?.clone();
        let inside = self.bridges.entry(bridge.clone()).or_default();
        // It does not say the type of the bridge. The channels of one call talk, but the ones of
        // others may only be parked in the same place.
        let call_of = &self.call_of;
        let uniqueid = &show.channel.uniqueid;
        let mut others = inside.iter().filter(|other| *other != uniqueid);
        let talks = others.any(|other| call_of.get(other) == Some(&call));
        push_new(inside, uniqueid);
        if !talks {
            return id;
        }
        let tracked = self.calls.get_mut(&call)?;
        for other in inside.iter() {
            if call_of.get(other) == Some(&call) {
                tracked.talk(bridge, other, at);
            }
        }
        Some(call)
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
            tracked.hung_up.insert(uniqueid.to_string());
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

    fn dial(&mut self, dial: &Dial, at: SystemTime) -> Option<String> {
        // `DialBegin` does not have it.
        let now = dial.status.as_deref().map(RingStatus::from_text);
        self.ring(dial.caller.as_ref(), &dial.destination, at, |step| {
            if let Activity::Ring { dial_string, .. } = &mut step.activity {
                if dial.dial_string.is_some() {
                    dial_string.clone_from(&dial.dial_string);
                }
            }
            if now.is_some() {
                step.stop_ringing(now, at);
            }
        })
    }

    fn ring_agent(
        &mut self,
        caller: Option<&Channel>,
        agent: Option<&Channel>,
        of: &str,
        name: &Option<String>,
        at: SystemTime,
        now: Option<RingStatus>,
    ) -> Option<String> {
        self.ring(caller, agent?, at, |step| {
            if let Activity::Ring {
                queue, member_name, ..
            } = &mut step.activity
            {
                *queue = Some(of.to_string());
                member_name.clone_from(name);
            }
            if now.is_some() {
                step.stop_ringing(now, at);
            }
        })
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
            tracked.leave_menu(uniqueid, at);
            let is_known = |step: &Step| step.is_ring_to(&to.uniqueid);
            let index = match tracked.call.steps.iter().rposition(is_known) {
                Some(index) => index,
                None => {
                    let activity = Activity::Ring {
                        to: to.uniqueid.clone(),
                        queue: None,
                        member_name: None,
                        dial_string: None,
                        status: None,
                    };
                    tracked.start(uniqueid, activity, at);
                    tracked.call.steps.len() - 1
                }
            };
            change(&mut tracked.call.steps[index]);
            Some(())
        });
        id.or(destination)
    }

    fn begin(&mut self, channel: &Channel, activity: Activity, at: SystemTime) -> Option<String> {
        self.change(channel, at, |tracked, uniqueid| {
            tracked.start(uniqueid, activity, at)
        })
    }

    fn stop(
        &mut self,
        channel: &Channel,
        at: SystemTime,
        is_it: impl Fn(&Activity) -> bool,
    ) -> Option<String> {
        self.change(channel, at, |tracked, uniqueid| {
            let is_it = |step: &Step| step.uniqueid == uniqueid && is_it(&step.activity);
            tracked.open(is_it)?.ended = Some(at);
            Some(())
        })
    }

    /// The calls of a bridge are not joined here. The server gives them one `linkedid` if they
    /// are one call now, and does not in a conference.
    fn enter(&mut self, bridge: &Bridge, channel: &Channel, at: SystemTime) -> Option<String> {
        let (id, is_new) = self.find(channel, at)?;
        let unchanged = is_new.then(|| id.clone());
        // It only has channels that wait, such as the parked ones.
        if bridge.bridge_type.as_deref() == Some("holding") {
            return unchanged;
        }
        let inside = self.bridges.entry(bridge.uniqueid.clone()).or_default();
        push_new(inside, &channel.uniqueid);
        if inside.len() < 2 {
            return unchanged;
        }
        // The one that was alone starts to talk too.
        if inside.len() == 2 {
            let other = inside
                .iter()
                .find(|other| **other != channel.uniqueid)?
                .clone();
            if let Some(other_id) = self.call_of.get(&other).cloned() {
                self.calls
                    .get_mut(&other_id)?
                    .talk(&bridge.uniqueid, &other, at);
                self.others.extend((other_id != id).then_some(other_id));
            }
        }
        let tracked = self.calls.get_mut(&id)?;
        tracked.talk(&bridge.uniqueid, &channel.uniqueid, at)?;
        Some(id)
    }

    fn leave(&mut self, bridge: &str, channel: &Channel, at: SystemTime) -> Option<String> {
        let mut alone = None;
        if let Some(inside) = self.bridges.get_mut(bridge) {
            inside.retain(|uniqueid| *uniqueid != channel.uniqueid);
            match inside.as_slice() {
                [] => {
                    self.bridges.remove(bridge);
                }
                [last] => alone = self.call_of.get(last).cloned(),
                _ => {}
            }
        }
        let id = self.change(channel, at, |tracked, uniqueid| {
            tracked.stop_talking(bridge, uniqueid, at)
        });
        // The one that is alone does not talk anymore.
        if let Some(alone) = alone {
            if let Some(tracked) = self.calls.get_mut(&alone) {
                tracked.close_talks(|of| of == bridge, at);
            }
            self.others
                .extend((id.as_ref() != Some(&alone)).then_some(alone));
        }
        id
    }
}

impl Tracked {
    fn new(id: &str, at: SystemTime, has_trunks: bool) -> Self {
        Self {
            call: Call {
                id: id.to_string(),
                joined: Vec::new(),
                started: at,
                ended: None,
                is_complete: true,
                channels: Vec::new(),
                steps: Vec::new(),
                omitted_steps: 0,
                has_trunks,
            },
            has_loss: false,
            is_login: false,
            without_start: HashSet::new(),
            gone: HashSet::new(),
            hung_up: HashSet::new(),
            choosing: HashSet::new(),
            finish_at: None,
        }
    }

    fn check_complete(&mut self) {
        self.call.is_complete = !self.has_loss && self.without_start.is_empty();
    }

    fn lose(&mut self) {
        self.has_loss = true;
        self.check_complete();
    }

    /// Adds a channel, and returns the one that it leaves out. Its creation was not seen,
    /// until [`Tracer::create`] says so.
    fn add(&mut self, channel: CallChannel) -> Option<String> {
        self.finish_at = None;
        self.without_start.insert(channel.uniqueid.clone());
        self.check_complete();
        self.call.channels.push(channel);
        if self.call.channels.len() <= LIMIT {
            return None;
        }
        let mut channels = self.call.channels.iter().skip(1);
        let index = channels.position(|channel| channel.ended.is_some())?;
        let dropped = self.call.channels.remove(index + 1).uniqueid;
        self.hung_up.remove(&dropped);
        self.choosing.remove(&dropped);
        Some(dropped)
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
        for step in other.call.steps {
            self.add_joined(step);
        }
        self.call.steps.sort_by_key(|step| step.started);
        self.call.omitted_steps += other.call.omitted_steps;
        self.has_loss |= other.has_loss;
        self.without_start.extend(other.without_start);
        self.gone.extend(other.gone);
        self.hung_up.extend(other.hung_up);
        self.choosing.extend(other.choosing);
        self.finish_at = None;
        self.check_complete();
    }

    /// Both calls have the same talk, if the server said late that they are one.
    fn add_joined(&mut self, step: Step) {
        if let Activity::Talk {
            bridge_uniqueid: bridge,
            participants,
        } = &step.activity
        {
            let is_same = |known: &&mut Step| {
                known.is_talk_of(bridge)
                    && known.ended.map_or(true, |ended| step.started < ended)
                    && step.ended.map_or(true, |ended| known.started < ended)
            };
            if let Some(known) = self.call.steps.iter_mut().find(is_same) {
                known.started = known.started.min(step.started);
                known.ended = known
                    .ended
                    .zip(step.ended)
                    .map(|(one, other)| one.max(other));
                if let Activity::Talk {
                    participants: all, ..
                } = &mut known.activity
                {
                    all.extend(participants.iter().cloned());
                    all.sort_by_key(|participant| participant.entered);
                }
                return;
            }
        }
        self.call.steps.push(step);
    }

    fn start(&mut self, channel: &str, activity: Activity, at: SystemTime) -> Option<()> {
        self.call.steps.push(Step {
            started: at,
            ended: None,
            uniqueid: channel.to_string(),
            activity,
        });
        if self.call.steps.len() > LIMIT {
            let is_unanswered = |step: &Step| match &step.activity {
                Activity::Ring { status, .. } => {
                    step.ended.is_some() && *status != Some(RingStatus::Answered)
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
            self.call.omitted_steps += 1;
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
        let last = steps.find_map(|step| match &step.activity {
            Activity::Talk { participants, .. } => {
                let mut inside = participants.iter().rev();
                inside.find(|inside| inside.uniqueid == channel)
            }
            _ => None,
        });
        let left = last.and_then(|inside| inside.left);
        let at = left.map_or(at, |left| left.min(at));
        self.happen(channel, activity, at)?;
        self.call.steps.sort_by_key(|step| step.started);
        Some(())
    }

    /// The last step like this that goes on.
    fn open(&mut self, is_it: impl Fn(&Step) -> bool) -> Option<&mut Step> {
        let mut steps = self.call.steps.iter_mut().rev();
        steps.find(|step| step.ended.is_none() && is_it(step))
    }

    /// Continues the talk of a bridge that stopped just now: see [`SWAP`]. This channel did not
    /// leave it.
    fn resume_talk(&mut self, bridge: &str, channel: &str, at: SystemTime) -> Option<()> {
        let mut steps = self.call.steps.iter_mut().rev();
        let step = steps.find(|step| step.is_talk_of(bridge))?;
        step.ended.filter(|ended| *ended + SWAP > at)?;
        let Activity::Talk { participants, .. } = &mut step.activity else {
            return None;
        };
        let mut inside = participants.iter_mut().rev();
        let inside = inside.find(|inside| inside.uniqueid == channel)?;
        inside.left = None;
        step.ended = None;
        Some(())
    }

    fn talk(&mut self, bridge: &str, channel: &str, at: SystemTime) -> Option<()> {
        let participant = Participant {
            uniqueid: channel.to_string(),
            entered: at,
            left: None,
        };
        self.resume_talk(bridge, channel, at);
        let Some(step) = self.open(|step| step.is_talk_of(bridge)) else {
            let (bridge, participants) = (bridge.to_string(), vec![participant]);
            return self.start(
                channel,
                Activity::Talk {
                    bridge_uniqueid: bridge,
                    participants,
                },
                at,
            );
        };
        let Activity::Talk { participants, .. } = &mut step.activity else {
            return None;
        };
        let is_inside = |inside: &Participant| inside.uniqueid == channel && inside.left.is_none();
        if participants.iter().any(is_inside) {
            return None;
        }
        if participants.len() < LIMIT {
            participants.push(participant);
        }
        Some(())
    }

    fn stop_talking(&mut self, bridge: &str, channel: &str, at: SystemTime) -> Option<()> {
        let step = self.open(|step| step.is_talk_of(bridge))?;
        let Activity::Talk { participants, .. } = &mut step.activity else {
            return None;
        };
        for inside in participants
            .iter_mut()
            .filter(|inside| inside.uniqueid == channel)
        {
            inside.left = inside.left.or(Some(at));
        }
        if participants.iter().all(|inside| inside.left.is_some()) {
            step.ended = Some(at);
        }
        Some(())
    }

    fn close_talks(&mut self, is_over: impl Fn(&str) -> bool, at: SystemTime) {
        for step in self
            .call
            .steps
            .iter_mut()
            .filter(|step| step.ended.is_none())
        {
            if let Activity::Talk {
                bridge_uniqueid: bridge,
                participants,
            } = &mut step.activity
            {
                if is_over(bridge) {
                    step.ended = Some(at);
                    for inside in participants {
                        inside.left = inside.left.or(Some(at));
                    }
                }
            }
        }
    }

    /// The call went on, without a choice.
    fn leave_menu(&mut self, channel: &str, at: SystemTime) {
        self.choosing.remove(channel);
        if let Some(step) = self.open(|step| step.is_menu_of(channel)) {
            step.ended = Some(at);
        }
    }

    /// The end of a channel. Returns the bridges where it was.
    fn close_steps_of(&mut self, channel: &str, at: SystemTime) -> Vec<String> {
        let mut bridges = Vec::new();
        let steps = self.call.steps.iter_mut();
        for step in steps.filter(|step| step.ended.is_none()) {
            match &step.activity {
                Activity::Talk {
                    bridge_uniqueid: bridge,
                    participants,
                } => {
                    if participants.iter().any(|inside| inside.uniqueid == channel) {
                        bridges.push(bridge.clone());
                    }
                }
                Activity::Ring { to, .. } if to == channel => step.ended = Some(at),
                _ if step.uniqueid == channel => step.ended = Some(at),
                _ => {}
            }
        }
        bridges
    }

    fn last_queue(&mut self, channel: &str) -> Option<&mut Step> {
        let mut steps = self.call.steps.iter_mut().rev();
        steps.find(|step| {
            step.uniqueid == channel && matches!(step.activity, Activity::Queue { .. })
        })
    }

    /// The first outcome is the one that counts.
    fn end_queue(&mut self, channel: &str, now: QueueOutcome) -> Option<()> {
        match &mut self.last_queue(channel)?.activity {
            Activity::Queue { outcome, .. } if outcome.is_none() => {
                *outcome = Some(now);
                Some(())
            }
            _ => None,
        }
    }

    fn follow_dialplan(&mut self, now: &Newexten, at: SystemTime) -> Option<()> {
        let channel = &now.channel;
        let uniqueid = &channel.uniqueid;
        let application = now.application.as_deref().unwrap_or_default();
        let is_in = |list: &[&str]| {
            list.iter()
                .any(|name| name.eq_ignore_ascii_case(application))
        };
        let (here, extension) = (channel.context.as_ref()?, channel.extension.as_ref()?);
        let mut changed = None;

        // Most channels are in none, and a long call has many steps.
        let menu = match self.choosing.contains(uniqueid) {
            true => {
                let mut steps = self.call.steps.iter_mut().rev();
                steps.find(|step| step.is_menu_of(uniqueid))
            }
            false => None,
        };
        if let Some(menu) = menu {
            let Activity::Menu {
                context,
                extension: from,
                choice,
                ..
            } = &mut menu.activity
            else {
                return None;
            };
            let is_here = context == here && from == extension;
            if is_here && is_in(&MENUS) && menu.ended.is_none() {
                return None;
            }
            // The extension `h` runs after the channel hung up.
            if !is_here && context == here && extension != "h" {
                *choice = Some(extension.clone());
            }
            if !is_here || !is_in(&BETWEEN) {
                self.choosing.remove(uniqueid);
            }
            changed = (!is_here || menu.ended.is_none()).then_some(());
            menu.ended = menu.ended.or(Some(at));
        }
        if is_in(&MENUS) {
            self.choosing.insert(uniqueid.clone());
            let activity = Activity::Menu {
                context: here.clone(),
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

fn kind(name: &str, trunks: &[String]) -> ChannelKind {
    // The server adds a dash and a number to the name of the device.
    let device = name.rsplit_once('-').map_or(name, |(device, _)| device);
    match name.starts_with("Local/") {
        true => ChannelKind::Local,
        false if trunks.iter().any(|trunk| trunk == device) => ChannelKind::Trunk,
        false => ChannelKind::Device,
    }
}

fn push_limited(items: &mut Vec<String>, item: String) {
    if items.len() < LIMIT {
        items.push(item);
    }
}

fn push_new(items: &mut Vec<String>, item: &str) {
    if !items.iter().any(|known| known == item) {
        items.push(item.to_string());
    }
}
