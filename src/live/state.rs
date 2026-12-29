use super::call::Call;
use super::calls::Tracer;
use super::{Change, Part};
use crate::events::{
    Channel, ContactStatus, Event, OutboundRegistrationDetail, QueueEntry, QueueMember, QueueParams,
};
use crate::{AmiMessage, Tenant};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant, SystemTime};

/// How many channels that ended it remembers, because their last events can arrive after
/// the `Hangup`.
const ENDED: usize = 1024;

/// What the server says of a device, such as a phone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DeviceState {
    /// The server does not know, or says something else.
    Unknown,
    /// It can be called.
    NotInUse,
    /// It is in a call.
    InUse,
    /// It does not accept calls.
    Busy,
    /// The server does not have it.
    Invalid,
    /// It is not registered, or does not answer.
    Unavailable,
    /// It rings.
    Ringing,
    /// It rings during another call.
    RingInUse,
    /// Its call is on hold.
    OnHold,
}

impl DeviceState {
    /// The numbers of [`QueueMember::status`].
    pub fn from_number(number: u32) -> Self {
        match number {
            1 => Self::NotInUse,
            2 => Self::InUse,
            3 => Self::Busy,
            4 => Self::Invalid,
            5 => Self::Unavailable,
            6 => Self::Ringing,
            7 => Self::RingInUse,
            8 => Self::OnHold,
            _ => Self::Unknown,
        }
    }

    /// The words of the server, which has two for each state.
    fn from_text(text: &str) -> Self {
        match text {
            "Not in use" | "NOT_INUSE" => Self::NotInUse,
            "In use" | "INUSE" => Self::InUse,
            "Busy" | "BUSY" => Self::Busy,
            "Invalid" | "INVALID" => Self::Invalid,
            "Unavailable" | "UNAVAILABLE" => Self::Unavailable,
            "Ringing" | "RINGING" => Self::Ringing,
            "Ring+Inuse" | "RINGINUSE" => Self::RingInUse,
            "On Hold" | "ONHOLD" => Self::OnHold,
            _ => Self::Unknown,
        }
    }
}

/// A queue, with who is in it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Queue {
    /// Its name.
    pub name: String,
    /// Its configuration and its counts, in the last answer of the server.
    pub params: Option<QueueParams>,
    /// Its members, by interface, such as `PJSIP/100`.
    pub members: BTreeMap<String, QueueMember>,
    /// Who waits, in the order of the queue.
    pub callers: Vec<Caller>,
}

/// Who waits in a queue.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Caller {
    /// The unique ID of the channel.
    pub uniqueid: String,
    /// The name of the channel.
    pub channel: String,
    /// The number of the caller.
    pub caller_id_number: Option<String>,
    /// The name of the caller.
    pub caller_id_name: Option<String>,
    /// When the wait started. The server only tells the seconds, so it is not exact.
    pub since: Instant,
}

/// A channel that exists.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LiveChannel {
    /// The channel, in its last event.
    pub channel: Channel,
    /// The application that it runs, such as `Queue`, in its last step of the dialplan.
    pub application: Option<String>,
    /// The arguments of the application.
    pub application_data: Option<String>,
    /// The unique ID of the bridge that it is in. The channels with the same one talk to
    /// each other: see [`State::channels_in_bridge`].
    pub bridge_uniqueid: Option<String>,
    /// When it started. The server only tells the seconds, so it is not exact.
    pub since: Instant,
}

/// A PJSIP endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Phone {
    /// The name of the endpoint.
    pub endpoint: String,
    /// Where it can be called. It is empty if nobody is registered.
    pub contacts: Vec<Contact>,
    /// What it does now.
    pub state: DeviceState,
}

/// Where a phone can be called.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Contact {
    /// The address, such as `sip:100@10.0.0.5:5060`.
    pub uri: String,
    /// `Reachable`, `Unreachable`, `NonQualified` if the server does not check it, or
    /// `Unknown`. `None` until it changes, also after a loss, because the answer of the
    /// server does not have it.
    pub status: Option<String>,
    /// How long the phone took to answer, if the server measured it.
    pub round_trip: Option<Duration>,
}

/// The registration of a PJSIP trunk in its provider.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Registration {
    /// The name of the registration in `pjsip.conf`.
    pub name: String,
    /// Whether it is registered.
    pub status: RegistrationStatus,
    /// Who registers, such as `sip:me@provider.example`.
    pub client_uri: Option<String>,
    /// Where, such as `sip:provider.example`.
    pub server_uri: Option<String>,
    /// The endpoint of the calls that come in by it, if the registration uses `line`.
    pub endpoint: Option<String>,
}

/// Whether a trunk is registered.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RegistrationStatus {
    /// The provider accepted it.
    Registered,
    /// It is not registered, for example because it has not started, or by an action.
    Unregistered,
    /// The provider refused it, or did not answer. The server may try again.
    Rejected,
    /// Another one, as the server says it.
    Other(String),
}

impl RegistrationStatus {
    fn from_text(text: Option<&str>) -> Self {
        // The server does not say it of the ones that it forgot, after an action on every one.
        match text.unwrap_or("Unregistered") {
            "Registered" => Self::Registered,
            "Unregistered" => Self::Unregistered,
            "Rejected" => Self::Rejected,
            other => Self::Other(other.to_string()),
        }
    }
}

impl From<OutboundRegistrationDetail> for Registration {
    fn from(detail: OutboundRegistrationDetail) -> Self {
        Self {
            status: RegistrationStatus::from_text(detail.status.as_deref()),
            name: detail.name,
            client_uri: detail.client_uri,
            server_uri: detail.server_uri,
            endpoint: detail.endpoint,
        }
    }
}

/// What is known of a part.
#[derive(Debug, Default)]
struct Known {
    is_ready: bool,
    /// Whether to ask also if it is ready.
    is_wanted: bool,
    /// The `ActionID` of the question, while its answer arrives.
    asked: Option<String>,
    /// Whether something of the answer arrived. See [`State::advances`].
    has_arrived: bool,
    /// What arrived since the question. The rest does not exist anymore when the answer ends.
    seen: HashSet<(String, String)>,
    /// Why the server did not answer the last time.
    refused: Option<String>,
}

/// The queues, the channels, the calls, the phones and the trunks, as the last events say. See
/// [`Live`](super::Live).
#[derive(Debug, Default)]
pub struct State {
    parts: Vec<(Part, Known)>,
    queues: BTreeMap<String, Queue>,
    channels: HashMap<String, LiveChannel>,
    phones: BTreeMap<String, Phone>,
    registrations: BTreeMap<String, Registration>,
    ended: Ended,
    tenant: Option<Tenant>,
    tracer: Option<Tracer>,
    trunks: Vec<String>,
}

/// In [`Known::seen`], for a channel that ended after the question. The answer can still have
/// it.
const HAS_ENDED: &str = "ended";

/// The channels that ended, up to [`ENDED`].
#[derive(Debug, Default)]
pub(super) struct Ended {
    order: VecDeque<String>,
    uniqueids: HashSet<String>,
}

impl Ended {
    pub(super) fn contains(&self, uniqueid: &str) -> bool {
        self.uniqueids.contains(uniqueid)
    }

    pub(super) fn remove(&mut self, uniqueid: &str) {
        if self.uniqueids.remove(uniqueid) {
            self.order.retain(|ended| ended != uniqueid);
        }
    }

    pub(super) fn add(&mut self, uniqueid: String) {
        if self.uniqueids.insert(uniqueid.clone()) {
            self.order.push_back(uniqueid);
        }
        if self.order.len() > ENDED {
            if let Some(oldest) = self.order.pop_front() {
                self.uniqueids.remove(&oldest);
            }
        }
    }
}

impl State {
    /// Whether every part is known. It is not before the first answer of the server, nor
    /// between a loss and the next answer.
    pub fn is_ready(&self) -> bool {
        !self.parts.is_empty() && self.parts.iter().all(|(_, known)| known.is_ready)
    }

    /// Whether this part is known, also when the server refuses another one.
    pub fn is_known(&self, part: Part) -> bool {
        let mut parts = self.parts.iter();
        parts.any(|(kept, known)| *kept == part && known.is_ready)
    }

    /// The queues, by name.
    pub fn queues(&self) -> impl Iterator<Item = &Queue> {
        self.queues.values()
    }

    /// The queue with this name.
    pub fn queue(&self, name: &str) -> Option<&Queue> {
        self.queues.get(name)
    }

    /// The channels, in no order.
    pub fn channels(&self) -> impl Iterator<Item = &LiveChannel> {
        self.channels.values()
    }

    /// The channel with this unique ID.
    pub fn channel(&self, uniqueid: &str) -> Option<&LiveChannel> {
        self.channels.get(uniqueid)
    }

    /// The channels in the bridge with this unique ID, which talk to each other.
    pub fn channels_in_bridge<'a>(
        &'a self,
        uniqueid: &'a str,
    ) -> impl Iterator<Item = &'a LiveChannel> + 'a {
        let channels = self.channels.values();
        channels.filter(move |live| live.bridge_uniqueid.as_deref() == Some(uniqueid))
    }

    /// The endpoints, by name.
    pub fn phones(&self) -> impl Iterator<Item = &Phone> {
        self.phones.values()
    }

    /// The endpoint with this name.
    pub fn phone(&self, endpoint: &str) -> Option<&Phone> {
        self.phones.get(endpoint)
    }

    pub(super) fn keep(&mut self, part: Part) {
        if self.known(part).is_none() {
            self.parts.push((part, Known::default()));
        }
    }

    /// The registrations of the trunks, by name. See
    /// [`Live::registrations`](super::Live::registrations).
    pub fn registrations(&self) -> impl Iterator<Item = &Registration> {
        self.registrations.values()
    }

    /// The registration of a trunk, by its name.
    pub fn registration(&self, name: &str) -> Option<&Registration> {
        self.registrations.get(name)
    }

    /// The calls that go on, in no order. See [`Live::calls`](super::Live::calls).
    pub fn calls(&self) -> impl Iterator<Item = &Call> {
        let calls = self.tracer.iter().flat_map(Tracer::calls);
        calls.filter(|call| self.owns_call(call))
    }

    /// A call that goes on, by its [`id`](Call::id).
    pub fn call(&self, id: &str) -> Option<&Call> {
        let call = self.tracer.as_ref()?.call(id)?;
        self.owns_call(call).then_some(call)
    }

    fn owns_name(&self, name: &str) -> bool {
        let tenant = self.tenant.as_ref();
        tenant.map_or(true, |tenant| tenant.owns_name(name))
    }

    /// A call is of a customer if one of its channels is.
    fn owns_call(&self, call: &Call) -> bool {
        self.tenant.as_ref().map_or(true, |tenant| {
            let mut channels = call.channels.iter();
            channels.any(|channel| tenant.owns_named(channel.tenant_id.as_ref(), &channel.name))
        })
    }

    pub(super) fn trace(&mut self) {
        let trunks = self.trunks.clone();
        self.tracer.get_or_insert_with(|| Tracer::new(trunks));
    }

    pub(super) fn set_trunks(&mut self, trunks: Vec<String>) {
        if let Some(tracer) = &mut self.tracer {
            tracer.trunks.clone_from(&trunks);
        }
        self.trunks = trunks;
    }

    /// Nothing else comes.
    pub(super) fn hurry_calls(&mut self) {
        if let Some(tracer) = &mut self.tracer {
            tracer.hurry();
        }
    }

    /// When to call [`finish_calls`](Self::finish_calls).
    pub(super) fn finish_at(&self) -> Option<tokio::time::Instant> {
        self.tracer.as_ref()?.finish_at()
    }

    pub(super) fn finish_calls(&mut self, changes: &mut VecDeque<Change>) {
        let calls = self.tracer.as_mut().map(Tracer::finish);
        for call in calls.into_iter().flatten() {
            if self.owns_call(&call) {
                let call = Box::new(call);
                changes.push_back(Change::CallEnded { call });
            }
        }
    }

    pub(super) fn restrict_to(&mut self, tenant: Tenant) {
        self.tenant = Some(tenant);
    }

    /// The parts that have to be asked, and are not yet.
    pub(super) fn to_ask(&self) -> Vec<Part> {
        let needs = |known: &Known| !known.is_ready || known.is_wanted;
        let parts = self.parts.iter();
        let parts = parts.filter(|(_, known)| known.asked.is_none() && needs(known));
        parts.map(|(part, _)| *part).collect()
    }

    /// Asks for everything again. What is being asked is asked once more after its answer,
    /// which may be from before what the caller wants to see.
    pub(super) fn want(&mut self) {
        for (_, known) in &mut self.parts {
            known.is_wanted = true;
        }
    }

    /// Whether something of the answer arrived since the last call.
    pub(super) fn advances(&mut self, part: Part) -> bool {
        let known = self.known(part);
        known.is_some_and(|known| std::mem::take(&mut known.has_arrived))
    }

    fn known(&mut self, part: Part) -> Option<&mut Known> {
        let mut parts = self.parts.iter_mut();
        parts
            .find(|(kept, _)| *kept == part)
            .map(|(_, known)| known)
    }

    fn see(&mut self, part: Part, name: &str, item: &str) {
        if let Some(known) = self.known(part).filter(|known| known.asked.is_some()) {
            known.seen.insert((name.to_string(), item.to_string()));
        }
    }

    /// Something that it does not know happened.
    pub(super) fn lose(&mut self, changes: &mut VecDeque<Change>) {
        for (_, known) in &mut self.parts {
            *known = Known::default();
        }
        if let Some(tracer) = &mut self.tracer {
            tracer.lose();
        }
        // The next answer does not have these, so they would stay as they were.
        for contact in self
            .phones
            .values_mut()
            .flat_map(|phone| &mut phone.contacts)
        {
            contact.status = None;
            contact.round_trip = None;
        }
        let queues = self.queues.values_mut();
        for member in queues.flat_map(|queue| queue.members.values_mut()) {
            member.ring_in_use = None;
        }
        changes.push_back(Change::NotReady);
    }

    /// The answer with this `ActionID` has everything that exists.
    pub(super) fn expect(&mut self, part: Part, id: String) {
        if let Some(known) = self.known(part) {
            known.asked = Some(id);
            known.is_wanted = false;
            known.seen.clear();
        }
    }

    pub(super) fn expects(&mut self, part: Part, id: &str) -> bool {
        let known = self.known(part);
        known.is_some_and(|known| known.asked.as_deref() == Some(id))
    }

    /// The question has no answer. What was known before it is still right.
    pub(super) fn give_up(&mut self, part: Part) {
        if let Some(known) = self.known(part) {
            known.asked = None;
            known.is_wanted = true;
            known.seen.clear();
        }
    }

    pub(super) fn refuse(&mut self, part: Part, message: String, changes: &mut VecDeque<Change>) {
        self.give_up(part);
        if let Some(known) = self.known(part) {
            if known.refused.as_ref() != Some(&message) {
                known.refused = Some(message.clone());
                changes.push_back(Change::Refused { part, message });
            }
        }
    }

    /// Removes what the answer does not have. Returns whether to ask again.
    pub(super) fn complete(&mut self, part: Part, changes: &mut VecDeque<Change>) -> bool {
        let was_ready = self.is_ready();
        let Some(known) = self.known(part) else {
            return false;
        };
        let is_wanted = known.is_wanted;
        let seen = std::mem::take(&mut known.seen);
        *known = Known {
            is_ready: true,
            is_wanted,
            ..Known::default()
        };
        let is_seen = |name: &str, item: &str| seen.contains(&(name.to_string(), item.to_string()));
        if let Some(tracer) = self.tracer.as_mut().filter(|_| part == Part::Channels) {
            tracer.retain(|uniqueid| is_seen(uniqueid, ""));
        }
        let mut keep = |name: &str, has_changed: bool, change: fn(String) -> Change| {
            let exists = is_seen(name, "");
            if has_changed || !exists {
                changes.push_back(change(name.to_string()));
            }
            exists
        };
        match part {
            Part::Queues => self.queues.retain(|name, queue| {
                let count = queue.members.len() + queue.callers.len();
                queue
                    .members
                    .retain(|interface, _| is_seen(name, interface));
                queue
                    .callers
                    .retain(|caller| is_seen(name, &caller.uniqueid));
                let has_changed = count != queue.members.len() + queue.callers.len();
                keep(name, has_changed, |name| Change::Queue { name })
            }),
            Part::Channels => self.channels.retain(|uniqueid, _| {
                keep(uniqueid, false, |uniqueid| Change::Channel { uniqueid })
            }),
            Part::Phones => self
                .phones
                .retain(|endpoint, _| keep(endpoint, false, |endpoint| Change::Phone { endpoint })),
            Part::Registrations => self
                .registrations
                .retain(|name, _| keep(name, false, |name| Change::Registration { name })),
        }
        let is_over = |(_, known): &(Part, Known)| known.asked.is_none() && !known.is_wanted;
        if self.is_ready() && (!was_ready || self.parts.iter().all(is_over)) {
            changes.push_back(Change::Ready);
        }
        is_wanted
    }

    /// Returns whether to ask again.
    pub(super) fn apply(&mut self, message: &AmiMessage, changes: &mut VecDeque<Change>) -> bool {
        if let Some(id) = message.get("ActionID") {
            let mut parts = self.parts.iter_mut();
            let part = parts.find(|(_, known)| known.asked.as_deref() == Some(id));
            match part {
                Some((part, _)) if message.name().ends_with("Complete") => {
                    let part = *part;
                    return self.complete(part, changes);
                }
                Some((_, known)) => known.has_arrived = true,
                // A question of the application, or an old one.
                None => return false,
            }
        }
        let event = Event::from(message);
        if let Some(tracer) = &mut self.tracer {
            let mut traced = VecDeque::new();
            tracer.apply(&event, time_of(message), &mut traced);
            // Also the ones that were joined to another one, which do not exist anymore.
            traced.retain(|change| match change {
                Change::Call { id } => {
                    let call = self
                        .tracer
                        .as_ref()
                        .and_then(|tracer| tracer.call_of_id(id));
                    call.map_or(true, |call| self.owns_call(call))
                }
                _ => true,
            });
            changes.append(&mut traced);
        }
        match &event {
            Event::QueueParams(_)
            | Event::QueueMember(_)
            | Event::QueueMemberAdded(_)
            | Event::QueueMemberPause(_)
            | Event::QueueMemberPenalty(_)
            | Event::QueueMemberRinginuse(_)
            | Event::QueueMemberStatus(_)
            | Event::QueueMemberRemoved(_)
            | Event::QueueEntry(_)
            | Event::QueueCallerJoin(_)
            | Event::QueueCallerLeave(_) => {
                if self.known(Part::Queues).is_some() {
                    self.apply_to_queues(event, changes);
                }
            }
            Event::EndpointList(_) | Event::ContactStatus(_) | Event::DeviceStateChange(_) => {
                if self.known(Part::Phones).is_some() {
                    self.apply_to_phones(event, changes);
                }
            }
            Event::OutboundRegistrationDetail(_) | Event::Registry(_) => {
                if self.known(Part::Registrations).is_some() {
                    return self.apply_to_registrations(event, changes);
                }
            }
            Event::Other => {}
            _ => {
                if self.known(Part::Channels).is_some() {
                    self.apply_to_channels(event, changes);
                }
            }
        }
        false
    }

    /// Changes a queue. `change` tells whether it is not the same after that.
    fn change_queue(
        &mut self,
        name: &str,
        item: &str,
        changes: &mut VecDeque<Change>,
        change: impl FnOnce(&mut Queue) -> bool,
    ) {
        if !self.owns_name(name) {
            return;
        }
        self.see(Part::Queues, name, "");
        self.see(Part::Queues, name, item);
        let is_new = !self.queues.contains_key(name);
        if is_new {
            let queue = Queue {
                name: name.to_string(),
                params: None,
                members: BTreeMap::new(),
                callers: Vec::new(),
            };
            self.queues.insert(name.to_string(), queue);
        }
        let has_changed = self.queues.get_mut(name).is_some_and(change);
        if is_new || has_changed {
            let name = name.to_string();
            changes.push_back(Change::Queue { name });
        }
    }

    /// An event from just before an answer can arrive after it. So each one replaces or
    /// removes what it is about, instead of counting.
    fn apply_to_queues(&mut self, event: Event, changes: &mut VecDeque<Change>) {
        match event {
            Event::QueueParams(params) => {
                let name = params.queue.clone();
                self.change_queue(&name, "", changes, |queue| {
                    replace(&mut queue.params, Some(params))
                });
            }
            Event::QueueMember(member)
            | Event::QueueMemberAdded(member)
            | Event::QueueMemberPause(member)
            | Event::QueueMemberPenalty(member)
            | Event::QueueMemberRinginuse(member)
            | Event::QueueMemberStatus(member) => {
                let (name, interface) = (member.queue.clone(), member.interface.clone());
                self.change_queue(&name, &interface, changes, |queue| queue.set_member(member));
            }
            Event::QueueMemberRemoved(member) => {
                self.change_queue(&member.queue, "", changes, |queue| {
                    queue.members.remove(&member.interface).is_some()
                });
            }
            Event::QueueEntry(entry) => {
                let (name, uniqueid) = (entry.queue.clone(), entry.uniqueid.clone());
                self.change_queue(&name, &uniqueid, changes, |queue| {
                    queue.set_caller(entry.position, entry.into())
                });
            }
            Event::QueueCallerJoin(join) => {
                let caller = Caller {
                    uniqueid: join.caller.uniqueid,
                    channel: join.caller.name,
                    caller_id_number: join.caller.caller_id_number,
                    caller_id_name: join.caller.caller_id_name,
                    since: Instant::now(),
                };
                let uniqueid = caller.uniqueid.clone();
                self.change_queue(&join.queue, &uniqueid, changes, |queue| {
                    // The answer has the place that it has now, if this comes late.
                    let is_new = queue.callers.iter().all(|c| c.uniqueid != caller.uniqueid);
                    is_new && queue.set_caller(join.position, caller)
                });
            }
            // Also comes after an agent answers, and after the caller gives up.
            Event::QueueCallerLeave(leave) => {
                self.change_queue(&leave.queue, "", changes, |queue| {
                    let (count, uniqueid) = (queue.callers.len(), &leave.caller.uniqueid);
                    queue.callers.retain(|caller| caller.uniqueid != *uniqueid);
                    count != queue.callers.len()
                });
            }
            _ => {}
        }
    }

    fn apply_to_channels(&mut self, event: Event, changes: &mut VecDeque<Change>) {
        match event {
            Event::Hangup(event) => {
                let uniqueid = event.channel.uniqueid;
                self.ended.add(uniqueid.clone());
                self.see(Part::Channels, &uniqueid, HAS_ENDED);
                if self.channels.remove(&uniqueid).is_some() {
                    changes.push_back(Change::Channel { uniqueid });
                }
            }
            Event::Rename(event) => {
                if let Some(live) = self.channels.get_mut(&event.uniqueid) {
                    live.channel.name = event.new_name;
                    let uniqueid = event.uniqueid;
                    changes.push_back(Change::Channel { uniqueid });
                }
            }
            Event::CoreShowChannel(show) => {
                let ended = (show.channel.uniqueid.clone(), HAS_ENDED.to_string());
                let known = self.known(Part::Channels);
                if known.is_some_and(|known| known.seen.contains(&ended)) {
                    return;
                }
                // It ended before the question, so this is another one with the same ID.
                self.ended.remove(&ended.0);
                self.change_channel(show.channel, changes, |live| {
                    live.since = earlier(live.since, show.duration);
                    let is_other = replace(&mut live.application, show.application);
                    let is_other =
                        replace(&mut live.application_data, show.application_data) | is_other;
                    replace(&mut live.bridge_uniqueid, show.bridge_uniqueid) | is_other
                });
            }
            Event::Newexten(step) => self.change_channel(step.channel, changes, |live| {
                let is_other = replace(&mut live.application, step.application);
                replace(&mut live.application_data, step.application_data) | is_other
            }),
            Event::BridgeEnter(event) => self.change_channel(event.channel, changes, |live| {
                replace(&mut live.bridge_uniqueid, Some(event.bridge.uniqueid))
            }),
            Event::BridgeLeave(event) => self.change_channel(event.channel, changes, |live| {
                // It may be in another one already.
                let is_in = live.bridge_uniqueid.as_ref() == Some(&event.bridge.uniqueid);
                is_in && replace(&mut live.bridge_uniqueid, None)
            }),
            Event::Newchannel(event) => {
                // The application can choose the ID, and use it again.
                let ended = (event.channel.uniqueid.clone(), HAS_ENDED.to_string());
                self.ended.remove(&ended.0);
                if let Some(known) = self.known(Part::Channels) {
                    known.seen.remove(&ended);
                }
                self.change_channel(event.channel, changes, |_| false);
            }
            Event::Newstate(event)
            | Event::NewConnectedLine(event)
            | Event::Hold(event)
            | Event::Unhold(event) => self.change_channel(event.channel, changes, |_| false),
            Event::NewCallerid(event) => self.change_channel(event.channel, changes, |_| false),
            Event::NewAccountCode(event) => {
                self.change_channel(event.channel, changes, |_| false);
            }
            _ => {}
        }
    }

    /// `change` tells whether the rest of the channel is not the same after it.
    fn change_channel(
        &mut self,
        channel: Channel,
        changes: &mut VecDeque<Change>,
        change: impl FnOnce(&mut LiveChannel) -> bool,
    ) {
        let uniqueid = channel.uniqueid.clone();
        if self.ended.contains(&uniqueid) {
            return;
        }
        let is_known = self.channels.contains_key(&uniqueid);
        let tenant = self.tenant.as_ref();
        let is_ours = is_known || tenant.map_or(true, |tenant| tenant.owns_channel(&channel));
        // Also the others: a call of this customer can have them.
        self.see(Part::Channels, &uniqueid, "");
        if !is_ours {
            return;
        }
        let has_changed = match self.channels.get_mut(&uniqueid) {
            Some(live) => replace(&mut live.channel, channel) | change(live),
            None => {
                let mut live = LiveChannel {
                    channel,
                    application: None,
                    application_data: None,
                    bridge_uniqueid: None,
                    since: Instant::now(),
                };
                change(&mut live);
                self.channels.insert(uniqueid.clone(), live);
                true
            }
        };
        if has_changed {
            changes.push_back(Change::Channel { uniqueid });
        }
    }

    fn apply_to_phones(&mut self, event: Event, changes: &mut VecDeque<Change>) {
        match event {
            Event::EndpointList(list) => {
                let state = list.device_state.as_deref().unwrap_or_default();
                self.change_phone(&list.endpoint, changes, |phone| {
                    phone.state = DeviceState::from_text(state);
                    phone.set_contacts(&list.contacts);
                });
            }
            Event::ContactStatus(status) => {
                if let Some(endpoint) = status.endpoint.clone() {
                    self.change_phone(&endpoint, changes, |phone| phone.set_contact(status));
                }
            }
            Event::DeviceStateChange(change) => {
                let endpoint = change.device.strip_prefix("PJSIP/");
                let state = change.state.as_deref().unwrap_or_default();
                // Other devices have a state too, also ones that do not exist.
                if let Some(endpoint) = endpoint.filter(|name| self.phones.contains_key(*name)) {
                    self.change_phone(endpoint, changes, |phone| {
                        phone.state = DeviceState::from_text(state);
                    });
                }
            }
            _ => {}
        }
    }

    /// Returns whether to ask again.
    fn apply_to_registrations(&mut self, event: Event, changes: &mut VecDeque<Change>) -> bool {
        match event {
            Event::OutboundRegistrationDetail(detail) => {
                if !self.owns_name(&detail.name) {
                    return false;
                }
                self.see(Part::Registrations, &detail.name, "");
                let registration = Registration::from(detail);
                let name = registration.name.clone();
                if self.registrations.get(&name) != Some(&registration) {
                    self.registrations.insert(name.clone(), registration);
                    changes.push_back(Change::Registration { name });
                }
            }
            // It does not have the name, only the addresses.
            Event::Registry(event) => {
                let status = RegistrationStatus::from_text(event.status.as_deref());
                let registrations = self.registrations.values_mut();
                let mut same: Vec<_> = registrations
                    .filter(|known| event.has_addresses(&known.client_uri, &known.server_uri))
                    .collect();
                if same.iter().all(|known| known.status == status) {
                    return false;
                }
                // Another customer may have one with the same addresses, which is not here.
                if let ([known], None) = (&mut same[..], &self.tenant) {
                    known.status = status;
                    let name = known.name.clone();
                    changes.push_back(Change::Registration { name });
                    return false;
                }
                // It does not say which one of them changed.
                if let Some(known) = self.known(Part::Registrations) {
                    known.is_wanted = true;
                }
                return true;
            }
            _ => {}
        }
        false
    }

    fn change_phone(
        &mut self,
        endpoint: &str,
        changes: &mut VecDeque<Change>,
        change: impl FnOnce(&mut Phone),
    ) {
        if !self.owns_name(endpoint) {
            return;
        }
        self.see(Part::Phones, endpoint, "");
        let before = self.phones.get(endpoint).cloned();
        let phone = self.phones.entry(endpoint.to_string());
        let phone = phone.or_insert_with(|| Phone {
            endpoint: endpoint.to_string(),
            contacts: Vec::new(),
            state: DeviceState::Unknown,
        });
        change(phone);
        if before.as_ref() != Some(phone) {
            let endpoint = endpoint.to_string();
            changes.push_back(Change::Phone { endpoint });
        }
    }
}

/// When it happened, if the server says it: see `timestampevents` in `manager.conf`.
fn time_of(message: &AmiMessage) -> SystemTime {
    let seconds = message.get("Timestamp").and_then(|text| text.parse().ok());
    let since = seconds.and_then(|seconds| Duration::try_from_secs_f64(seconds).ok());
    let time = since.and_then(|since| SystemTime::UNIX_EPOCH.checked_add(since));
    time.unwrap_or_else(SystemTime::now)
}

/// Tells whether it was another value.
fn replace<T: PartialEq>(old: &mut T, new: T) -> bool {
    let is_other = *old != new;
    *old = new;
    is_other
}

impl Queue {
    fn set_member(&mut self, mut member: QueueMember) -> bool {
        match self.members.get_mut(&member.interface) {
            Some(known) => {
                // The answer of `QueueStatus` does not have it.
                member.ring_in_use = member.ring_in_use.or(known.ring_in_use);
                replace(known, member)
            }
            None => {
                self.members.insert(member.interface.clone(), member);
                true
            }
        }
    }

    fn set_caller(&mut self, position: Option<u32>, mut caller: Caller) -> bool {
        let index = position.map_or(usize::MAX, |position| position as usize);
        let mut callers = self.callers.iter();
        let known = callers.position(|c| c.uniqueid == caller.uniqueid);
        let known = known.map(|index| (index, self.callers.remove(index)));
        let index = index.saturating_sub(1).min(self.callers.len());
        let is_same = known.is_some_and(|(old_index, known)| {
            // Each answer has another rounding.
            caller.since = known.since;
            old_index == index && known == caller
        });
        self.callers.insert(index, caller);
        !is_same
    }
}

impl From<QueueEntry> for Caller {
    fn from(entry: QueueEntry) -> Self {
        Self {
            uniqueid: entry.uniqueid,
            channel: entry.channel,
            caller_id_number: entry.caller_id_number,
            caller_id_name: entry.caller_id_name,
            since: earlier(Instant::now(), entry.wait),
        }
    }
}

impl Phone {
    /// The answer has the AOR, a `/` and the address, and nothing else.
    fn set_contacts(&mut self, contacts: &[String]) {
        let known = std::mem::take(&mut self.contacts);
        let uris = contacts
            .iter()
            .filter_map(|contact| contact.split_once('/'));
        self.contacts = uris
            .map(|(_, uri)| {
                let known = known.iter().find(|contact| contact.uri == uri);
                known.cloned().unwrap_or_else(|| Contact {
                    uri: uri.to_string(),
                    status: None,
                    round_trip: None,
                })
            })
            .collect();
    }

    fn set_contact(&mut self, status: ContactStatus) {
        let Some(uri) = status.uri else {
            return;
        };
        let known = self.contacts.iter().position(|contact| contact.uri == uri);
        if status.status.as_deref() == Some("Removed") {
            if let Some(index) = known {
                self.contacts.remove(index);
            }
            return;
        }
        let contact = Contact {
            uri,
            status: status.status,
            round_trip: status.round_trip,
        };
        match known {
            Some(index) => self.contacts[index] = contact,
            None => self.contacts.push(contact),
        }
    }
}

/// `now`, or when something of this age started, if that is before it.
fn earlier(now: Instant, age: Option<Duration>) -> Instant {
    let start = age.and_then(|age| Instant::now().checked_sub(age));
    start.map_or(now, |start| start.min(now))
}
