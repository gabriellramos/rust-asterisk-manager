use super::{Change, Part};
use crate::events::{Channel, ContactStatus, Event, QueueEntry, QueueMember, QueueParams};
use crate::AmiMessage;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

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
    pub number: Option<String>,
    /// The name of the caller.
    pub name: Option<String>,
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
    /// each other: see [`State::bridge`].
    pub bridge: Option<String>,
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
    /// `Reachable`, `Unreachable` or `NonQualified`. `None` until it changes, because the
    /// first answer of the server does not have it.
    pub status: Option<String>,
    /// How long the phone took to answer, if the server measured it.
    pub round_trip: Option<Duration>,
}

/// What is known of a part.
#[derive(Debug, Default)]
struct Known {
    is_ready: bool,
    /// The `ActionID` of the question, while its answer arrives.
    asked: Option<String>,
    /// What arrived since the question. The rest does not exist anymore when the answer ends.
    seen: HashSet<(String, String)>,
}

impl Known {
    fn see(&mut self, name: &str, item: &str) {
        if self.asked.is_some() {
            self.seen.insert((name.to_string(), item.to_string()));
        }
    }
}

/// The queues, the channels and the phones, as the last events say. See
/// [`Live`](super::Live).
#[derive(Debug, Default)]
pub struct State {
    parts: Vec<(Part, Known)>,
    queues: BTreeMap<String, Queue>,
    channels: HashMap<String, LiveChannel>,
    phones: BTreeMap<String, Phone>,
    ended: VecDeque<String>,
}

impl State {
    /// Whether every part is known. It is not before the first answer of the server, nor
    /// between a loss and the next answer.
    pub fn is_ready(&self) -> bool {
        self.parts.iter().all(|(_, known)| known.is_ready)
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
    pub fn bridge<'a>(&'a self, uniqueid: &'a str) -> impl Iterator<Item = &'a LiveChannel> + 'a {
        let is_in = move |channel: &&LiveChannel| channel.bridge.as_deref() == Some(uniqueid);
        self.channels.values().filter(is_in)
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

    pub(super) fn parts(&self) -> Vec<Part> {
        self.parts.iter().map(|(part, _)| *part).collect()
    }

    fn known(&mut self, part: Part) -> Option<&mut Known> {
        let mut parts = self.parts.iter_mut();
        parts
            .find(|(kept, _)| *kept == part)
            .map(|(_, known)| known)
    }

    /// Something that it does not know happened.
    pub(super) fn lose(&mut self, changes: &mut VecDeque<Change>) {
        let was_ready = self.is_ready();
        for (_, known) in &mut self.parts {
            *known = Known::default();
        }
        if was_ready && !self.is_ready() {
            changes.push_back(Change::NotReady);
        }
    }

    /// The answer with this `ActionID` has everything that exists.
    pub(super) fn expect(&mut self, part: Part, id: String) {
        if let Some(known) = self.known(part) {
            known.asked = Some(id);
            known.seen.clear();
        }
    }

    pub(super) fn expects(&mut self, part: Part, id: &str) -> bool {
        let known = self.known(part);
        known.is_some_and(|known| known.asked.as_deref() == Some(id))
    }

    pub(super) fn give_up(&mut self, part: Part) {
        if let Some(known) = self.known(part) {
            *known = Known::default();
        }
    }

    /// Removes what the answer does not have.
    pub(super) fn complete(&mut self, part: Part, changes: &mut VecDeque<Change>) {
        let was_ready = self.is_ready();
        let Some(known) = self.known(part) else {
            return;
        };
        let seen = std::mem::take(&mut known.seen);
        known.asked = None;
        known.is_ready = true;
        let is_seen = |name: &str, item: &str| seen.contains(&(name.to_string(), item.to_string()));
        match part {
            Part::Queues => self.queues.retain(|name, queue| {
                let count = queue.members.len() + queue.callers.len();
                queue
                    .members
                    .retain(|interface, _| is_seen(name, interface));
                queue
                    .callers
                    .retain(|caller| is_seen(name, &caller.uniqueid));
                let exists = is_seen(name, "");
                if !exists || count != queue.members.len() + queue.callers.len() {
                    changes.push_back(Change::Queue(name.clone()));
                }
                exists
            }),
            Part::Channels => self.channels.retain(|uniqueid, _| {
                let exists = is_seen(uniqueid, "");
                if !exists {
                    changes.push_back(Change::Channel(uniqueid.clone()));
                }
                exists
            }),
            Part::Phones => self.phones.retain(|endpoint, _| {
                let exists = is_seen(endpoint, "");
                if !exists {
                    changes.push_back(Change::Phone(endpoint.clone()));
                }
                exists
            }),
        }
        if !was_ready && self.is_ready() {
            changes.push_back(Change::Ready);
        }
    }

    pub(super) fn apply(&mut self, message: &AmiMessage, changes: &mut VecDeque<Change>) {
        for part in self.parts() {
            match part {
                Part::Queues => self.apply_to_queues(message, changes),
                Part::Channels => self.apply_to_channels(message, changes),
                Part::Phones => self.apply_to_phones(message, changes),
            }
            let end = match part {
                Part::Queues => "QueueStatusComplete",
                Part::Channels => "CoreShowChannelsComplete",
                Part::Phones => "EndpointListComplete",
            };
            let id = message.get("ActionID").filter(|_| message.name() == end);
            if id.is_some_and(|id| self.expects(part, id)) {
                self.complete(part, changes);
            }
        }
    }

    /// Changes a queue, and tells it if it is not the same after that.
    fn change_queue(
        &mut self,
        name: &str,
        item: &str,
        changes: &mut VecDeque<Change>,
        change: impl FnOnce(&mut Queue),
    ) {
        if let Some(known) = self.known(Part::Queues) {
            known.see(name, "");
            known.see(name, item);
        }
        let is_new = !self.queues.contains_key(name);
        let queue = self
            .queues
            .entry(name.to_string())
            .or_insert_with(|| Queue {
                name: name.to_string(),
                params: None,
                members: BTreeMap::new(),
                callers: Vec::new(),
            });
        let before = queue.clone();
        change(queue);
        if is_new || *queue != before {
            changes.push_back(Change::Queue(name.to_string()));
        }
    }

    /// An event from just before an answer can arrive after it. So each one replaces or
    /// removes what it is about, instead of counting.
    fn apply_to_queues(&mut self, message: &AmiMessage, changes: &mut VecDeque<Change>) {
        match Event::from(message) {
            Event::QueueParams(params) => {
                let name = params.queue.clone();
                self.change_queue(&name, "", changes, |queue| queue.params = Some(params));
            }
            Event::QueueMember(member)
            | Event::QueueMemberAdded(member)
            | Event::QueueMemberPause(member)
            | Event::QueueMemberPenalty(member)
            | Event::QueueMemberRinginuse(member)
            | Event::QueueMemberStatus(member) => {
                let (name, interface) = (member.queue.clone(), member.interface.clone());
                self.change_queue(&name, &interface, changes, |queue| {
                    queue.set_member(member);
                });
            }
            Event::QueueMemberRemoved(member) => {
                self.change_queue(&member.queue, "", changes, |queue| {
                    queue.members.remove(&member.interface);
                });
            }
            Event::QueueEntry(entry) => {
                let (name, uniqueid) = (entry.queue.clone(), entry.uniqueid.clone());
                let position = entry.position;
                self.change_queue(&name, &uniqueid, changes, |queue| {
                    queue.set_caller(position, entry.into());
                });
            }
            Event::QueueCallerJoin(join) => {
                let caller = Caller {
                    uniqueid: join.caller.uniqueid,
                    channel: join.caller.name,
                    number: join.caller.caller_id_number,
                    name: join.caller.caller_id_name,
                    since: Instant::now(),
                };
                let uniqueid = caller.uniqueid.clone();
                self.change_queue(&join.queue, &uniqueid, changes, |queue| {
                    queue.set_caller(join.position, caller);
                });
            }
            // Also comes after an agent answers, and after the caller gives up.
            Event::QueueCallerLeave(leave) => {
                self.change_queue(&leave.queue, "", changes, |queue| {
                    let uniqueid = &leave.caller.uniqueid;
                    queue.callers.retain(|caller| caller.uniqueid != *uniqueid);
                });
            }
            _ => {}
        }
    }

    fn apply_to_channels(&mut self, message: &AmiMessage, changes: &mut VecDeque<Change>) {
        match Event::from(message) {
            Event::Hangup(event) => {
                let uniqueid = event.channel.uniqueid;
                if self.channels.remove(&uniqueid).is_some() {
                    changes.push_back(Change::Channel(uniqueid.clone()));
                }
                if self.ended.len() == ENDED {
                    self.ended.pop_front();
                }
                self.ended.push_back(uniqueid);
            }
            Event::Rename(event) => {
                if let Some(live) = self.channels.get_mut(&event.uniqueid) {
                    live.channel.name = event.new_name;
                    changes.push_back(Change::Channel(event.uniqueid));
                }
            }
            Event::CoreShowChannel(show) => self.change_channel(show.channel, changes, |live| {
                live.application = show.application;
                live.application_data = show.application_data;
                live.bridge = show.bridge_uniqueid;
                live.since = earlier(live.since, show.duration);
            }),
            Event::Newexten(step) => self.change_channel(step.channel, changes, |live| {
                live.application = step.application;
                live.application_data = step.application_data;
            }),
            Event::BridgeEnter(event) => self.change_channel(event.channel, changes, |live| {
                live.bridge = Some(event.bridge.uniqueid);
            }),
            Event::BridgeLeave(event) => self.change_channel(event.channel, changes, |live| {
                // It may be in another one already.
                if live.bridge.as_ref() == Some(&event.bridge.uniqueid) {
                    live.bridge = None;
                }
            }),
            Event::Newchannel(event)
            | Event::Newstate(event)
            | Event::NewConnectedLine(event)
            | Event::Hold(event)
            | Event::Unhold(event) => self.change_channel(event.channel, changes, |_| {}),
            Event::NewCallerid(event) => self.change_channel(event.channel, changes, |_| {}),
            Event::NewAccountCode(event) => self.change_channel(event.channel, changes, |_| {}),
            _ => {}
        }
    }

    fn change_channel(
        &mut self,
        channel: Channel,
        changes: &mut VecDeque<Change>,
        change: impl FnOnce(&mut LiveChannel),
    ) {
        let uniqueid = channel.uniqueid.clone();
        if self.ended.contains(&uniqueid) {
            return;
        }
        if let Some(known) = self.known(Part::Channels) {
            known.see(&uniqueid, "");
        }
        let before = self.channels.get(&uniqueid).cloned();
        let live = self.channels.entry(uniqueid.clone());
        let live = live.or_insert_with(|| LiveChannel {
            channel: channel.clone(),
            application: None,
            application_data: None,
            bridge: None,
            since: Instant::now(),
        });
        live.channel = channel;
        change(live);
        if before.as_ref() != Some(live) {
            changes.push_back(Change::Channel(uniqueid));
        }
    }

    fn apply_to_phones(&mut self, message: &AmiMessage, changes: &mut VecDeque<Change>) {
        match Event::from(message) {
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

    fn change_phone(
        &mut self,
        endpoint: &str,
        changes: &mut VecDeque<Change>,
        change: impl FnOnce(&mut Phone),
    ) {
        if let Some(known) = self.known(Part::Phones) {
            known.see(endpoint, "");
        }
        let before = self.phones.get(endpoint).cloned();
        let phone = self.phones.entry(endpoint.to_string());
        let phone = phone.or_insert_with(|| Phone {
            endpoint: endpoint.to_string(),
            contacts: Vec::new(),
            state: DeviceState::Unknown,
        });
        change(phone);
        if before.as_ref() != Some(phone) {
            changes.push_back(Change::Phone(endpoint.to_string()));
        }
    }
}

impl Queue {
    fn set_member(&mut self, mut member: QueueMember) {
        let known = self.members.get(&member.interface);
        // The answer of `QueueStatus` does not have it.
        let ring_in_use = known.and_then(|known| known.ring_in_use);
        member.ring_in_use = member.ring_in_use.or(ring_in_use);
        self.members.insert(member.interface.clone(), member);
    }

    fn set_caller(&mut self, position: Option<u32>, mut caller: Caller) {
        let known = self
            .callers
            .iter()
            .position(|c| c.uniqueid == caller.uniqueid);
        if let Some(index) = known {
            // Each answer has another rounding.
            caller.since = self.callers.remove(index).since;
        }
        let index = position.map_or(self.callers.len(), |position| position as usize);
        let index = index.saturating_sub(1).min(self.callers.len());
        self.callers.insert(index, caller);
    }
}

impl From<QueueEntry> for Caller {
    fn from(entry: QueueEntry) -> Self {
        Self {
            uniqueid: entry.uniqueid,
            channel: entry.channel,
            number: entry.caller_id_number,
            name: entry.caller_id_name,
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
