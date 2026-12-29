//! The state of the queues, the channels, the calls, the phones and the trunks, kept from the
//! events.
//!
//! [`Live`] reads the updates of a connection. It asks the server for the state after each
//! connection, and when it loses events, and tells what changes.
//!
//! ```rust,no_run
//! # async fn example(options: asterisk_manager::resilient::ResilientOptions) -> Result<(), asterisk_manager::AmiError> {
//! use asterisk_manager::live::{Change, Live};
//! use asterisk_manager::resilient::ResilientBuilder;
//!
//! let (manager, updates) = ResilientBuilder::new(options).connect_with_messages().await?;
//! let mut live = Live::new(manager, updates).queues().phones();
//! while let Some(change) = live.next().await {
//!     match change {
//!         Change::Ready => println!("{} queues", live.state().queues().count()),
//!         Change::Queue { name, .. } => match live.state().queue(&name) {
//!             Some(queue) => println!("{name}: {} waiting", queue.callers.len()),
//!             None => println!("{name} does not exist anymore"),
//!         },
//!         _ => {}
//!     }
//! }
//! # Ok(())
//! # }
//! ```
//!
//! To also read every event, look at the updates before `Live` does. They have the same
//! order, and the losses:
//!
//! ```rust,no_run
//! # async fn example(options: asterisk_manager::resilient::ResilientOptions) -> Result<(), asterisk_manager::AmiError> {
//! # use asterisk_manager::{live::Live, resilient::ResilientBuilder};
//! use asterisk_manager::Update;
//! use tokio_stream::StreamExt;
//!
//! let (manager, updates) = ResilientBuilder::new(options).connect_with_messages().await?;
//! let updates = updates.map(|update| {
//!     if let Update::Message(message) = &update {
//!         println!("{}", message.name());
//!     }
//!     update
//! });
//! let live = Live::new(manager, updates).queues();
//! # Ok(())
//! # }
//! ```
//!
//! # The calls
//!
//! [`Live::calls`] follows each call, with what happens to it. The whole of it comes when it
//! ends:
//!
//! ```rust,no_run
//! # async fn example(options: asterisk_manager::resilient::ResilientOptions) -> Result<(), asterisk_manager::AmiError> {
//! # use asterisk_manager::{live::{Change, Live}, resilient::ResilientBuilder};
//! use asterisk_manager::live::Activity;
//!
//! let (manager, updates) = ResilientBuilder::new(options).connect_with_messages().await?;
//! let mut live = Live::new(manager, updates).calls().trunks(["PJSIP/provider"]);
//! while let Some(change) = live.next().await {
//!     let Change::CallEnded { call, .. } = change else {
//!         continue;
//!     };
//!     for step in &call.steps {
//!         match &step.activity {
//!             Activity::Menu { digits, .. } => println!("pressed {digits}"),
//!             Activity::Queue { queue, outcome, .. } => println!("{queue}: {outcome:?}"),
//!             Activity::Ring { to, status, .. } => println!("{to} rang: {status:?}"),
//!             _ => {}
//!         }
//!     }
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # What the user of AMI needs
//!
//! In `manager.conf`. Without the class to read, the state is ready but never changes.
//!
//! | Part | `read` | `write` |
//! |---|---|---|
//! | [`queues`](Live::queues) | `agent` | |
//! | [`channels`](Live::channels) | `call`, and `dialplan` for the applications | `system` or `reporting` |
//! | [`calls`](Live::calls) | `call`, `agent` for the queues, `dialplan` and `dtmf` for the menus, and `user` for `UserEvent` | as `channels` |
//! | [`phones`](Live::phones) | `system`, and `call` for the states | `system` |
//! | [`registrations`](Live::registrations) | `system` | `system` or `reporting` |
//!
//! # What it cannot know
//!
//! The server has no event for these. Use [`Live::refresh`] after a change that you know of:
//!
//! - A reload that adds, changes or removes a queue, its static members, an endpoint or the
//!   registration of a trunk, and
//!   the realtime members that are added to or removed from the database.
//! - `QueueChangePriorityCaller`.
//! - The application that `Originate` connects a channel to. It has only the steps of the
//!   dialplan.
//!
//! Also:
//!
//! - The counts of [`Queue::params`] are the ones of the last answer.
//! - `QueueStatus` does not say whether a member can ring in another call, so it is not known
//!   until it changes.
//! - The state of a phone needs the module `res_manager_devicestate` to follow its changes.
//! - An [`EventFilter`](crate::EventFilter) leaves out events, but not the answers of the
//!   server. **What the filter leaves out stays as it was in the last answer.** For the queues
//!   of one customer, use [`Live::tenant`] with [`Tenant::filter`].

#![warn(missing_docs)]

mod call;
mod calls;
#[cfg(test)]
mod calls_tests;
mod state;
#[cfg(test)]
mod tests;

pub use call::{
    Activity, Call, CallChannel, ChannelKind, Direction, Participant, QueueOutcome, RingStatus,
    Step,
};
pub use state::{
    Caller, Contact, DeviceState, LiveChannel, Phone, Queue, Registration, RegistrationStatus,
    State,
};

use crate::actions::{
    is_empty_list, CoreShowChannels, PJSIPShowEndpoints, PJSIPShowRegistrationsOutbound,
    QueueStatus,
};
use crate::{ActionRequest, AmiError, Manager, SendError, Tenant, Update, LOG_TARGET};
use std::collections::VecDeque;
use std::time::Duration;
use tokio::task::{JoinError, JoinSet};
use tokio::time::Instant;
use tokio_stream::{Stream, StreamExt};
use uuid::Uuid;

/// How long to wait before asking again, after losing events or without an answer. The
/// answers are events too, so a slow reader could lose even more.
const PAUSE: Duration = Duration::from_secs(5);

/// How long to wait for a list, while nothing of it arrives.
const TIMEOUT: Duration = Duration::from_secs(30);

/// How long to wait before asking for what the server refused, for example because the module
/// was not loaded yet.
const REFUSED_PAUSE: Duration = Duration::from_secs(30);

/// How late a question can be. After that it goes before the updates, which may never stop.
const LATE: Duration = Duration::from_secs(1);

/// A part of the state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Part {
    /// The queues, with their members and callers.
    Queues,
    /// The channels, with their bridges.
    Channels,
    /// The PJSIP endpoints, with their contacts.
    Phones,
    /// The registrations of the PJSIP trunks in their providers.
    Registrations,
}

impl Part {
    fn request(self) -> ActionRequest {
        match self {
            Self::Queues => QueueStatus::new().into(),
            Self::Channels => CoreShowChannels::new().into(),
            Self::Phones => PJSIPShowEndpoints::new().into(),
            Self::Registrations => PJSIPShowRegistrationsOutbound::new().into(),
        }
    }
}

/// What changed in a [`State`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Change {
    /// Every part is known now. It also comes at the end of a [`Live::refresh`].
    Ready,
    /// The connection or some events were lost, so the state may be wrong until the next
    /// [`Ready`](Self::Ready). It still has what was known. It comes for each loss.
    NotReady,
    /// The queue, one of its members or one of its callers. It may not exist anymore.
    #[non_exhaustive]
    Queue {
        /// The name of the queue.
        name: String,
    },
    /// A channel. It may not exist anymore.
    #[non_exhaustive]
    Channel {
        /// The unique ID of the channel.
        uniqueid: String,
    },
    /// An endpoint. It may not exist anymore.
    #[non_exhaustive]
    Phone {
        /// The name of the endpoint.
        endpoint: String,
    },
    /// The registration of a trunk. It may not exist anymore.
    #[non_exhaustive]
    Registration {
        /// The name of the registration.
        name: String,
    },
    /// A call: a step started or ended, or a channel. It may not exist anymore, if it was
    /// joined to another one.
    #[non_exhaustive]
    Call {
        /// See [`Call::id`].
        id: String,
    },
    /// A call ended, a moment ago. The state does not have it anymore.
    #[non_exhaustive]
    CallEnded {
        /// Everything that happened to it.
        call: Box<Call>,
    },
    /// The server does not give this part, for example because the user has no permission or
    /// a module is not loaded. The state is not ready without it, unless it was known: see
    /// [`State::is_known`] for the other parts. It is asked again from time to time, and this only comes again with another message or
    /// after a loss.
    #[non_exhaustive]
    Refused {
        /// What it refused.
        part: Part,
        /// The reason of the server.
        message: String,
    },
    /// The manager will not connect again. See [`Update::GaveUp`].
    #[non_exhaustive]
    GaveUp {
        /// The last error.
        reason: String,
    },
}

/// Keeps a [`State`] from the updates of a connection. See the [module](self).
///
/// Choose at least one part: [`queues`](Self::queues), [`channels`](Self::channels),
/// [`calls`](Self::calls), [`phones`](Self::phones) or [`registrations`](Self::registrations).
#[must_use = "it only works while you call `next`"]
pub struct Live<S> {
    manager: Manager,
    updates: S,
    state: State,
    /// The questions, with their `ActionID` and why they have no answer.
    answers: JoinSet<(Part, String, SendError)>,
    /// When to ask, if it has to.
    ask_at: Option<Instant>,
    asked_at: Option<Instant>,
    /// Whether the updates ended.
    has_ended: bool,
    changes: VecDeque<Change>,
}

impl<S: Stream<Item = Update> + Unpin> Live<S> {
    /// `updates` has to be of the same `manager`, as the ones of
    /// [`ResilientBuilder::connect_with_messages`](crate::resilient::ResilientBuilder::connect_with_messages).
    /// With others, the answers never arrive.
    ///
    /// It keeps nothing until it is told what: see [`queues`](Self::queues),
    /// [`channels`](Self::channels), [`calls`](Self::calls), [`phones`](Self::phones) and
    /// [`registrations`](Self::registrations).
    pub fn new(manager: Manager, updates: S) -> Self {
        Self {
            manager,
            updates,
            state: State::default(),
            answers: JoinSet::new(),
            ask_at: None,
            asked_at: None,
            has_ended: false,
            changes: VecDeque::new(),
        }
    }

    /// Keeps the queues, with their members and callers.
    pub fn queues(self) -> Self {
        self.with(Part::Queues)
    }

    /// Keeps the channels, with their bridges.
    pub fn channels(self) -> Self {
        self.with(Part::Channels)
    }

    /// Follows each call, with its menus, queues, agents, trunks and transfers: see
    /// [`State::calls`], and [`Change::CallEnded`] for the whole of it. It also keeps the
    /// [`channels`](Self::channels).
    ///
    /// The calls that an agent of `agents.conf` takes in one login are not joined. Each one has
    /// its queue and its times, but not the channel of the agent, which is in the call of the
    /// login.
    ///
    /// With [`tenant`](Self::tenant), a call is of the customer if one of its channels is, and
    /// has all of its channels, also the ones of others.
    ///
    /// The times are the ones of the server with `timestampevents = yes` in `manager.conf`.
    /// Without it, they are when each event is read.
    pub fn calls(mut self) -> Self {
        self.state.trace();
        self.with(Part::Channels)
    }

    /// Keeps the registrations of the PJSIP trunks in their providers. A trunk without a
    /// registration, which the provider knows by its address, is not here.
    ///
    /// **The answer of the server has the passwords of the trunks**, in messages that anybody
    /// with [`messages_stream`](crate::Manager::messages_stream) of the same manager also
    /// receives.
    ///
    /// After
    /// [`PJSIPUnregister::every_registration`](crate::actions::PJSIPUnregister::every_registration),
    /// use [`refresh`](Self::refresh): not every one has an event.
    ///
    /// For one customer, [`Tenant::filter`] leaves out the event that says that a registration
    /// changed, because it has no name. Without it, the state only changes with
    /// [`refresh`](Self::refresh). To receive it, which also has the addresses of the trunks of
    /// the other ones:
    ///
    /// ```rust
    /// use asterisk_manager::{EventFilter, Tenant};
    ///
    /// let filter = Tenant::new("acme").filter().or(EventFilter::only(["Registry"]));
    /// ```
    pub fn registrations(self) -> Self {
        self.with(Part::Registrations)
    }

    /// The names of the devices that are trunks, such as `PJSIP/provider`, for the
    /// [`calls`](Self::calls): the server does not say it. They replace the ones of another
    /// use. Call it before [`next`](Self::next).
    pub fn trunks<T: Into<String>>(mut self, names: impl IntoIterator<Item = T>) -> Self {
        self.state
            .set_trunks(names.into_iter().map(Into::into).collect());

        self
    }

    /// Keeps the PJSIP endpoints, with their contacts.
    pub fn phones(self) -> Self {
        self.with(Part::Phones)
    }

    /// Keeps only what is of this customer, by the names of the queues and of the endpoints,
    /// and by the tenant or the name of the channels. Call it before [`next`](Self::next).
    ///
    /// Use it also with [`Tenant::filter`]: the server answers with the ones of everybody.
    pub fn tenant(mut self, tenant: Tenant) -> Self {
        self.state.restrict_to(tenant);
        self
    }

    fn with(mut self, part: Part) -> Self {
        self.state.keep(part);
        self.ask_at = Some(Instant::now());
        self
    }

    /// The state now.
    pub fn state(&self) -> &State {
        &self.state
    }

    /// Asks the server for the state again, for what has no event. The state stays ready, and
    /// [`Change::Ready`] comes when every part has its answer. What fails is asked again.
    pub fn refresh(&mut self) {
        self.state.want();
        self.ask_at = Some(Instant::now());
    }

    /// Reads the updates until something changes. It returns `None` when they end.
    ///
    /// Nothing is lost if it is cancelled, for example in a `select!`.
    pub async fn next(&mut self) -> Option<Change> {
        loop {
            while let Some(answer) = self.answers.try_join_next() {
                self.read_answer(answer);
            }
            if self.ask_at.is_some_and(|at| at + LATE < Instant::now()) {
                self.ask();
            }
            let finish_at = self.state.finish_at();
            if finish_at.is_some_and(|at| at <= Instant::now()) {
                self.state.finish_calls(&mut self.changes);
                continue;
            }
            if let Some(change) = self.changes.pop_front() {
                return Some(change);
            }
            if self.has_ended {
                return None;
            }
            let ask_at = self.ask_at.unwrap_or_else(Instant::now);
            let timer = finish_at.unwrap_or_else(Instant::now);
            tokio::select! {
                // First the updates that arrived: one of them may be the connection.
                biased;
                update = self.updates.next(), if !self.has_ended => match update {
                    Some(update) => self.read(update),
                    None => {
                        self.has_ended = true;
                        self.state.hurry_calls();
                    }
                },
                Some(answer) = self.answers.join_next() => self.read_answer(answer),
                () = tokio::time::sleep_until(ask_at), if self.ask_at.is_some() => self.ask(),
                () = tokio::time::sleep_until(timer), if finish_at.is_some() => {}
            }
        }
    }

    fn read(&mut self, update: Update) {
        match update {
            Update::Message(message) => {
                let ask_again = self.state.apply(&message, &mut self.changes);
                // What it refused while it was starting may exist now.
                let is_booted = message.name() == "FullyBooted";
                if ask_again || is_booted && !self.state.to_ask().is_empty() {
                    self.ask_at = Some(Instant::now());
                }
            }
            Update::Connected => self.ask_at = Some(Instant::now()),
            Update::Missed(_) => {
                self.state.lose(&mut self.changes);
                self.ask_again_after(PAUSE);
            }
            Update::Disconnected { .. } => {
                self.state.lose(&mut self.changes);
                self.ask_at = None;
            }
            Update::GaveUp { reason } => self.changes.push_back(Change::GaveUp { reason }),
        }
    }

    /// Asks this long after the last time, or before if something else needs it.
    fn ask_again_after(&mut self, pause: Duration) {
        let now = Instant::now();
        let at = self.asked_at.map_or(now, |asked_at| asked_at + pause);
        let at = at.max(now);
        self.ask_at = Some(self.ask_at.map_or(at, |earlier| earlier.min(at)));
    }

    fn ask(&mut self) {
        self.ask_at = None;
        self.asked_at = Some(Instant::now());
        for part in self.state.to_ask() {
            let id = Uuid::new_v4().to_string();
            let request = part.request().header("ActionID", &id);
            self.state.expect(part, id.clone());
            let manager = self.manager.clone();
            // In another task, to not stop reading. The list arrives in the updates.
            self.answers.spawn(async move {
                match manager.ask(&request).await {
                    Ok(_) => no_answer(part, id).await,
                    Err(error) => (part, id, error),
                }
            });
        }
    }

    /// Why a question has no answer. If the list has already ended, it does not matter.
    fn read_answer(&mut self, answer: Result<(Part, String, SendError), JoinError>) {
        // It only fails if the runtime stops, or by a panic.
        let Ok((part, id, error)) = answer else {
            return;
        };
        if !self.state.expects(part, &id) {
            return;
        }
        match error {
            // The application may be slow to read it.
            SendError::NoResponse(AmiError::Timeout) if self.state.advances(part) => {
                self.answers.spawn(no_answer(part, id));
            }
            SendError::Refused(response) => {
                let message = response.message.unwrap_or_default();
                if part == Part::Phones && is_empty_list(&message) {
                    if self.state.complete(part, &mut self.changes) {
                        self.ask_at = Some(Instant::now());
                    }
                } else {
                    self.state.refuse(part, message, &mut self.changes);
                    self.ask_again_after(REFUSED_PAUSE);
                }
            }
            error => {
                log::warn!(target: LOG_TARGET, "cannot ask for the state: {error}");
                self.state.give_up(part);
                self.ask_again_after(PAUSE);
            }
        }
    }
}

async fn no_answer(part: Part, id: String) -> (Part, String, SendError) {
    tokio::time::sleep(TIMEOUT).await;
    (part, id, SendError::NoResponse(AmiError::Timeout))
}
